//! What the hosted web app asks of an agent (ADR 0026): relayed as a command
//! to the daemon whose reports say it runs the thread's agent, and answered
//! with the daemon's answer, at the same paths as the daemon's own web API.

use std::collections::{HashMap, HashSet};
use std::str::FromStr;
use std::sync::Arc;
use std::time::Duration;

use axum::extract::{Extension, Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{Value, json};
use silt_proto::{AgentReport, Capabilities, ErrorReply, KeptMrView, RelayRequest, RemoteCommand};
use silt_types::{DeltaId, DeviceId, ThreadId};

use crate::app::Browser;
use crate::control::{self, Relay};
use crate::{ApiError, Caller, Server, UserId, id_bytes, id_from};

/// How long the browser waits for the daemon to answer.
const ANSWER_WAIT: Duration = Duration::from_secs(30);
/// How long a stop waits to reach the device answering the question.
const STOP_WAIT: Duration = Duration::from_secs(10);
/// How long a page's read of the thread's files waits on a device before the server reads them itself.
const FILES_WAIT: Duration = Duration::from_secs(8);
/// How long a page's question waits for an agent's answer (ADR 0072).
const SAMPLE_WAIT: Duration = Duration::from_secs(120);
/// How long a prompt left for an offline device waits for it.
const QUEUED_WAIT: Duration = Duration::from_secs(7 * 24 * 60 * 60);

pub(crate) fn routes() -> Router<Server> {
    Router::new()
        .route("/app/api/threads/{id}/live", get(live))
        .route("/app/api/threads/{id}/agent/prompt", post(prompt))
        .route("/app/api/threads/{id}/agent/steer", post(steer))
        .route("/app/api/threads/{id}/agent/cancel", post(cancel))
        .route("/app/api/threads/{id}/agent/interrupt", post(interrupt))
        .route("/app/api/threads/{id}/agent/answer", post(answer))
        .route("/app/api/threads/{id}/agent/reply", post(reply))
        .route("/app/api/threads/{id}/agent/stop", post(stop))
        .route("/app/api/threads/{id}/agent/preset", post(preset))
        .route("/app/api/threads/{id}/agent/mode", post(mode))
        .route("/app/api/threads/{id}/agent/setting", post(setting))
        .route("/app/api/threads/{id}/agent/sign-in", post(sign_in))
        .route("/app/api/threads/{id}/agent/sign-in/code", post(sign_in_code))
        .route("/app/api/threads/{id}/agent/sign-in/cancel", post(sign_in_cancel))
        .route("/app/api/threads/{id}/queue", post(enqueue))
        .route("/app/api/threads/{id}/continue", post(continue_on))
        .route("/app/api/mrs/{id}", get(mr_details))
        .route("/app/api/mrs/{id}/diff", get(mr_diff_file))
        .route("/app/api/mrs/{id}/diff/stats", get(mr_diff_stats))
        .route("/app/api/mrs/{id}/seen", axum::routing::put(mr_seen))
        .route("/app/api/threads/{id}/files/at", get(file_at))
        .route("/app/api/threads/{id}/artifacts/{artifact}/sample", post(sample))
        .route("/app/api/threads/{id}/artifacts/{artifact}/sample/{ask}", get(sample_so_far))
        .route("/app/api/threads/{id}/artifacts/{artifact}/sample/{ask}/stop", post(sample_stop))
        .route("/app/api/threads/{id}/artifacts/{artifact}/sample/{ask}/tools/{call}", post(sample_tool_result))
        .route("/app/api/threads/{id}/artifacts/{artifact}/files", post(page_files))
        .route("/app/api/threads/{id}/artifacts/{artifact}/mcp", post(page_mcp))
}

/// A file at a version for a permalink, from one of the person's devices,
/// as the server has the thread's edits but not the git texts they start
/// from (ADR 0031).
async fn file_at(
    State(server): State<Server>,
    Extension(browser): Extension<Browser>,
    Path(id): Path<String>,
    Query(query): Query<silt_proto::view::FileQuery>,
) -> Result<Json<Value>, Refused> {
    let thread = thread_for(&server, browser.user, &id).await?;
    let command = RemoteCommand::FileAt { path: query.path, at: query.at };
    Ok(Json(ask_any_device(&server, browser, thread, command).await?))
}

#[derive(Deserialize)]
struct SampleAsk {
    /// The page's name for the question, under which what's said so far
    /// is read while it streams.
    #[serde(default)]
    ask: Option<String>,
    input: Value,
    #[serde(default)]
    images: Vec<silt_proto::artifact::SampleImage>,
    #[serde(default)]
    model: silt_proto::artifact::SampleModel,
    #[serde(default)]
    tools: Vec<silt_proto::artifact::SampleTool>,
}

/// A page's question, answered by the agent of one of the person's own
/// online computers (ADR 0072), as the server runs no agent.
async fn sample(
    State(server): State<Server>,
    Extension(browser): Extension<Browser>,
    Path((id, artifact)): Path<(String, String)>,
    Json(asked): Json<SampleAsk>,
) -> Result<Json<Value>, Refused> {
    let thread = thread_for(&server, browser.user, &id).await?;
    let latest = crate::browse::readable_artifact(&server, browser.user, &id, &artifact, None).await?;
    if !latest.capabilities.as_ref().is_some_and(|declared| declared.contains_key("sample")) {
        return Err(Refused(StatusCode::BAD_REQUEST, format!("artifact {artifact} doesn't declare sample")));
    }
    consented(&server, browser.user, &id, &artifact, "sample").await?;
    let question = silt_proto::artifact::sample_question(&asked.input).map_err(|why| Refused(StatusCode::BAD_REQUEST, why))?;
    silt_proto::artifact::sample_images(&asked.images).map_err(|why| Refused(StatusCode::BAD_REQUEST, why))?;
    let declared = latest.capabilities.clone().unwrap_or_default();
    if !asked.images.is_empty() && !silt_proto::artifact::sample_takes_images(&declared) {
        return Err(Refused(StatusCode::BAD_REQUEST, format!("artifact {artifact} doesn't declare sample with images")));
    }
    asked.model.resolved().map_err(|why| Refused(StatusCode::BAD_REQUEST, why))?;
    silt_proto::artifact::sample_tools(&asked.tools).map_err(|why| Refused(StatusCode::BAD_REQUEST, why))?;
    if !asked.tools.is_empty() && asked.ask.is_none() {
        return Err(Refused(StatusCode::BAD_REQUEST, "a question with tools has a name, for its calls to reach the page".into()));
    }
    if !server.shared.control.may_sample(browser.user) {
        return Err(Refused(
            StatusCode::TOO_MANY_REQUESTS,
            format!("rate limited: your pages ask at most {} questions a minute", crate::control::SAMPLES_PER_MINUTE),
        ));
    }
    let command = RemoteCommand::Sample { question, images: asked.images, model: asked.model, tools: asked.tools };
    let ask =
        asked.ask.filter(|ask| (1..=64).contains(&ask.len()) && ask.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'));
    let watched = ask.clone().map(|ask| (browser.user, ask));
    // Forgotten however this ends, a browser that went away included.
    let _forget = ask.map(|ask| Forget { server: server.clone(), user: browser.user, ask });
    let answered = ask_device_watched(&server, browser, thread, command, SAMPLE_WAIT, watched).await;
    Ok(Json(answered?))
}

/// The page stopped asking its question named `ask`: the device answering
/// it hears so and ends its agent's run. Nothing is waited for.
async fn sample_stop(
    State(server): State<Server>,
    Extension(browser): Extension<Browser>,
    Path((id, _, ask)): Path<(String, String, String)>,
) -> Result<StatusCode, Refused> {
    let thread = thread_for(&server, browser.user, &id).await?;
    let Some((relay, device)) = server.shared.control.asked_on(browser.user, &ask) else { return Ok(StatusCode::NO_CONTENT) };
    let command = RemoteCommand::StopSample { relay };
    if let Err(needs) = browser.capabilities.allow(&command) {
        return Err(Refused(StatusCode::FORBIDDEN, format!("this phone may not {needs}; change that on the Devices page")));
    }
    let stop =
        Relay { device, thread, sender: browser.user, from: None, capabilities: browser.capabilities, command, ttl: STOP_WAIT };
    control::relay(&server, stop).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// What the agent has said so far of a page's question named `ask`, while
/// a device answers it.
async fn sample_so_far(
    State(server): State<Server>,
    Extension(browser): Extension<Browser>,
    Path((_, _, ask)): Path<(String, String, String)>,
) -> Result<Json<Value>, Refused> {
    let text = server.shared.control.said_so_far(browser.user, &ask).unwrap_or_default();
    let calls = server.shared.control.calls_waiting(browser.user, &ask);
    Ok(Json(serde_json::json!({ "text": text, "calls": calls })))
}

/// The page's answer to the agent's call of one of its tools, which the
/// device answering the question waits for.
async fn sample_tool_result(
    State(server): State<Server>,
    Extension(browser): Extension<Browser>,
    Path((_, _, ask, call)): Path<(String, String, String, u32)>,
    Json(result): Json<Value>,
) -> Result<StatusCode, Refused> {
    if server.shared.control.answer_call(browser.user, &ask, call, result) {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(Refused(StatusCode::NOT_FOUND, "no such call is waiting".into()))
    }
}

/// The thread's files for a page, read by one of the person's devices that
/// holds the family (ADR 0078), or, when none answers, folded here from the
/// family's deltas and its git mirror.
async fn page_files(
    State(server): State<Server>,
    Extension(browser): Extension<Browser>,
    Path((id, artifact)): Path<(String, String)>,
    Json(asked): Json<silt_proto::page::FilesRequest>,
) -> Result<Json<Value>, Refused> {
    let thread = thread_for(&server, browser.user, &id).await?;
    let latest = crate::browse::readable_artifact(&server, browser.user, &id, &artifact, None).await?;
    if !latest.capabilities.as_ref().is_some_and(|declared| declared.contains_key("files")) {
        return Err(Refused(StatusCode::BAD_REQUEST, format!("artifact {artifact} doesn't declare files")));
    }
    consented(&server, browser.user, &id, &artifact, "files").await?;
    let config = latest.capabilities.as_ref().and_then(|declared| declared.get("files")).cloned().unwrap_or_default();
    // A device reads its own files at once, so one that's slow to answer has likely gone, and the server answers instead.
    match ask_device_within(&server, browser, thread, RemoteCommand::PageFiles { artifact, asked: asked.clone() }, FILES_WAIT)
        .await
    {
        Err(Refused(StatusCode::CONFLICT, _)) => {
            Ok(Json(crate::browse::projected_files(&server, browser.user, &id, config, asked).await?))
        }
        answered => Ok(Json(answered?)),
    }
}

/// A page's call of the person's page connectors, run by one of their own
/// online computers, where the connectors are (ADR 0080).
async fn page_mcp(
    State(server): State<Server>,
    Extension(browser): Extension<Browser>,
    Path((id, artifact)): Path<(String, String)>,
    Json(asked): Json<Value>,
) -> Result<Json<Value>, Refused> {
    let thread = thread_for(&server, browser.user, &id).await?;
    let latest = crate::browse::readable_artifact(&server, browser.user, &id, &artifact, None).await?;
    if !latest.capabilities.as_ref().is_some_and(|declared| declared.contains_key("mcp")) {
        return Err(Refused(StatusCode::BAD_REQUEST, format!("artifact {artifact} doesn't declare mcp")));
    }
    consented(&server, browser.user, &id, &artifact, "mcp").await?;
    Ok(Json(ask_device_within(&server, browser, thread, RemoteCommand::PageMcp { artifact, asked }, SAMPLE_WAIT).await?))
}

/// Forgets a named question when its request ends.
struct Forget {
    server: Server,
    user: UserId,
    ask: String,
}

impl Drop for Forget {
    fn drop(&mut self) {
        self.server.shared.control.forget_ask(self.user, &self.ask);
    }
}

/// Refuses a page's call of `capability` unless the person allowed what the
/// artifact's latest version declares of it. The page holding the frame
/// asks them; this stands behind it (ADR 0072).
async fn consented(server: &Server, user: UserId, id: &str, artifact: &str, capability: &str) -> Result<(), Refused> {
    let grants = crate::browse::grants_held(server, user, id, artifact).await?;
    if grants.get(capability).is_some_and(|state| state == "granted") {
        return Ok(());
    }
    Err(Refused(StatusCode::FORBIDDEN, format!("not_granted: the person hasn't allowed this page {capability}")))
}

/// How long one device's view of a merge request stands in for asking
/// again, as the hosted app fetches every few seconds.
const MR_VIEW_FOR: Duration = Duration::from_secs(15);

/// Has one of the person's online devices answer `command`, trying each
/// until one can: any that holds the family can.
async fn ask_any_device(server: &Server, browser: Browser, thread: ThreadId, command: RemoteCommand) -> Result<Value, Refused> {
    ask_device_within(server, browser, thread, command, ANSWER_WAIT).await
}

async fn ask_device_within(
    server: &Server,
    browser: Browser,
    thread: ThreadId,
    command: RemoteCommand,
    wait: Duration,
) -> Result<Value, Refused> {
    ask_device_watched(server, browser, thread, command, wait, None).await
}

/// [`ask_device_within`], noting each command relayed as the one answering
/// `watched`, a person's named question, so what's said so far can be read.
async fn ask_device_watched(
    server: &Server,
    browser: Browser,
    thread: ThreadId,
    command: RemoteCommand,
    wait: Duration,
    watched: Option<(crate::UserId, String)>,
) -> Result<Value, Refused> {
    if let Err(needs) = browser.capabilities.allow(&command) {
        return Err(Refused(StatusCode::FORBIDDEN, format!("this phone may not {needs}; change that on the Devices page")));
    }
    let mut last = "none of your devices is online to show the changes".to_owned();
    for device in crate::accounts::devices_of(server.db(), browser.user).await? {
        if !server.shared.control.heard(device.id).await.0 {
            continue;
        }
        let relay = Relay {
            device: device.id,
            thread,
            sender: browser.user,
            from: None,
            capabilities: browser.capabilities,
            command: command.clone(),
            ttl: wait,
        };
        let id = control::relay(server, relay).await?;
        if let Some((user, ask)) = &watched {
            server.shared.control.asked(*user, ask.clone(), id, device.id);
        }
        match control::answer_of(server, id, wait).await? {
            Some(answer) if answer.ok => return Ok(answer.data),
            Some(answer) => last = answer.message,
            None => last = format!("{} didn't answer", device.name),
        }
    }
    Err(Refused(StatusCode::CONFLICT, last))
}

/// Whose view of which merge request, with git's rewrites and other
/// agents' edits left out or not (ADR 0069, ADR 0089).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct MrView {
    user: crate::UserId,
    mr: String,
    hide_git: bool,
    hide_others: bool,
}

/// A merge request as the server holds it, with its files and diff from
/// one of the person's devices when one is online (ADR 0026).
async fn mr_details(
    State(server): State<Server>,
    Extension(browser): Extension<Browser>,
    Path(id): Path<String>,
    Query(query): Query<silt_proto::view::GitQuery>,
    Query(brief): Query<silt_proto::view::MrQuery>,
) -> Result<Json<Value>, Refused> {
    let silt_log::Hide { git: hide_git, others: hide_others } = query.hide();
    let Json(own) = crate::browse::merge_request(State(server.clone()), Extension(browser), Path(id.clone())).await?;
    let mut details = serde_json::to_value(&own).map_err(crate::ServerError::from)?;
    if !browser.capabilities.review {
        if brief.brief {
            silt_proto::view::brief_mr(&mut details);
        }
        return Ok(Json(details));
    }
    // The person sees it, as it was found among what they read.
    let found = server.shared.index.lock().await.request_named(&own.mr.id);
    let view = match found {
        Some((mr, target)) => mr_view(&server, browser, (mr, target, own.mr.status == "open"), (hide_git, hide_others)).await?,
        None => None,
    };
    if let Some(view) = view {
        for field in ["diff", "conflicts", "files", "binary_conflicts"] {
            details[field] = view[field].clone();
        }
    }
    // Too large to read whole, its files are asked for a page at a time,
    // from the diff kept here a while (ADR 0193).
    let split = std::sync::Arc::new(silt_proto::view::split_mr(&mut details));
    let key = MrView { user: browser.user, mr: id, hide_git, hide_others };
    let mut kept = server.shared.mr_diffs.lock().await;
    kept.retain(|_, (at, _)| at.elapsed() < MR_VIEW_FOR);
    kept.insert(key, (std::time::Instant::now(), split));
    drop(kept);
    if brief.brief {
        silt_proto::view::brief_mr(&mut details);
    }
    Ok(Json(details))
}

#[derive(Deserialize, Default)]
struct MrDiffQuery {
    #[serde(default)]
    offset: usize,
    limit: Option<usize>,
    filter: Option<String>,
    path: Option<String>,
}

/// A merge request's diff cut into its files: as last shown to this person,
/// else shown again.
async fn mr_split(
    server: &Server,
    browser: Browser,
    id: String,
    query: silt_proto::view::GitQuery,
) -> Result<std::sync::Arc<silt_proto::view::SplitDiff>, Refused> {
    let silt_log::Hide { git: hide_git, others: hide_others } = query.hide();
    let key = MrView { user: browser.user, mr: id.clone(), hide_git, hide_others };
    let kept = server
        .shared
        .mr_diffs
        .lock()
        .await
        .get(&key)
        .filter(|(at, _)| at.elapsed() < MR_VIEW_FOR)
        .map(|(_, split)| split.clone());
    if let Some(split) = kept {
        return Ok(split);
    }
    let brief = silt_proto::view::MrQuery::default();
    let _shown = mr_details(State(server.clone()), Extension(browser), Path(id), Query(query), Query(brief)).await?;
    let kept = server.shared.mr_diffs.lock().await.get(&key).map(|(_, split)| split.clone());
    Ok(kept.unwrap_or_default())
}

/// A page of a merge request's files with their counts, and what they all
/// add up to (ADR 0193).
async fn mr_diff_stats(
    State(server): State<Server>,
    Extension(browser): Extension<Browser>,
    Path(id): Path<String>,
    Query(query): Query<silt_proto::view::GitQuery>,
    Query(page): Query<MrDiffQuery>,
) -> Result<Json<silt_proto::view::DiffStatsPage>, Refused> {
    let split = mr_split(&server, browser, id, query).await?;
    let page = silt_proto::view::StatsPage { offset: page.offset, limit: page.limit, filter: page.filter };
    Ok(Json(split.page(&page)))
}

/// One file of a merge request's diff.
async fn mr_diff_file(
    State(server): State<Server>,
    Extension(browser): Extension<Browser>,
    Path(id): Path<String>,
    Query(query): Query<silt_proto::view::GitQuery>,
    Query(asked): Query<MrDiffQuery>,
) -> Result<Json<String>, Refused> {
    let split = mr_split(&server, browser, id, query).await?;
    Ok(Json(split.file(asked.path.as_deref().unwrap_or_default()).unwrap_or_default().to_owned()))
}

/// A merge request's changes, as the server kept them while they hold,
/// else as one of the person's devices shows them (ADR 0192).
async fn mr_view(
    server: &Server,
    browser: Browser,
    (mr, target, open): (DeltaId, ThreadId, bool),
    (hide_git, hide_others): (bool, bool),
) -> Result<Option<Value>, Refused> {
    // A view with nothing left out is the one devices hand over.
    let kept = if hide_git || hide_others { None } else { server.shared.kept_mr_views.lock().await.get(mr) };
    if kept.is_some()
        && let Some(holds) = kept_view(server, mr, target, open).await
    {
        return Ok(Some(kept_details(server, browser.user, mr, &holds).await?));
    }
    let key = MrView { user: browser.user, mr: mr.to_string(), hide_git, hide_others };
    let cached =
        server.shared.mr_views.lock().await.get(&key).filter(|(at, _)| at.elapsed() < MR_VIEW_FOR).map(|(_, view)| view.clone());
    if cached.is_some() {
        return Ok(cached);
    }
    let command = RemoteCommand::MrShow { mr: mr.to_string(), hide_git, hide_others };
    match ask_any_device(server, browser, target, command).await {
        Ok(view) => {
            server.shared.mr_views.lock().await.insert(key, (std::time::Instant::now(), view.clone()));
            Ok(Some(view))
        }
        // Changes a device computed earlier beat none.
        Err(_) => match &kept {
            Some(kept) => Ok(Some(kept_details(server, browser.user, mr, kept).await?)),
            None => Ok(None),
        },
    }
}

#[derive(Deserialize)]
struct SeenBody {
    path: String,
    seen: bool,
}

/// Marks a file seen through a device, which knows the file as it is now.
async fn mr_seen(
    State(server): State<Server>,
    Extension(browser): Extension<Browser>,
    Path(id): Path<String>,
    Json(body): Json<SeenBody>,
) -> Result<Json<Value>, Refused> {
    let (_, request, _) = crate::browse::seen_request(&server, browser.user, &id).await?;
    let command = RemoteCommand::MrSeen { mr: request.id.to_string(), path: body.path, seen: body.seen };
    let answer = ask_any_device(&server, browser, request.target, command).await?;
    let mut views = server.shared.mr_views.lock().await;
    for (hide_git, hide_others) in [(false, false), (true, false), (false, true), (true, true)] {
        views.remove(&MrView { user: browser.user, mr: request.id.to_string(), hide_git, hide_others });
    }
    drop(views);
    // Its stats pages carry each file's mark: the next is made from the request shown again.
    let full = request.id.to_string();
    server.shared.mr_diffs.lock().await.retain(|view, _| view.user != browser.user || (view.mr != id && view.mr != full));
    Ok(Json(answer))
}

/// For a daemon passing on what its own web UI asks of an agent running on
/// another of the person's devices, and handing over what it computed of a
/// merge request.
pub(crate) fn device_routes() -> Router<Server> {
    Router::new()
        .route("/v1/threads/{id}/relay", post(device_relay))
        .route("/v1/mrs/{id}/view", axum::routing::put(keep_view).layer(axum::extract::DefaultBodyLimit::max(KEPT_VIEW_BYTES)))
}

/// The largest view of one merge request kept.
const KEPT_VIEW_BYTES: usize = 32 << 20;
/// How much the views kept take at most, together.
const KEPT_VIEWS_BYTES: usize = 256 << 20;

/// Merge requests' changes as a device last computed them, so the hosted
/// app shows them without asking a device while they hold (ADR 0192).
/// They're computed again from the deltas, so a restart only loses them
/// until a device next hands them over.
#[derive(Default)]
pub(crate) struct KeptViews {
    views: HashMap<DeltaId, (u64, Arc<KeptMrView>)>,
    bytes: usize,
    /// Advanced with each one kept, to let go of the oldest first.
    next: u64,
}

impl KeptViews {
    fn keep(&mut self, mr: DeltaId, view: KeptMrView) {
        let size = view_size(&view);
        if let Some((_, old)) = self.views.remove(&mr) {
            self.bytes -= view_size(&old);
        }
        while self.bytes + size > KEPT_VIEWS_BYTES {
            let Some(oldest) = self.views.iter().min_by_key(|(_, (at, _))| *at).map(|(mr, _)| *mr) else {
                break;
            };
            let (_, old) = self.views.remove(&oldest).expect("just found");
            self.bytes -= view_size(&old);
        }
        self.next += 1;
        self.bytes += size;
        self.views.insert(mr, (self.next, Arc::new(view)));
    }

    fn get(&self, mr: DeltaId) -> Option<Arc<KeptMrView>> {
        self.views.get(&mr).map(|(_, view)| Arc::clone(view))
    }
}

fn view_size(view: &KeptMrView) -> usize {
    view.diff.len()
        + view.conflicts.iter().map(String::len).sum::<usize>()
        + view.files.iter().map(|(path, hash)| path.len() + hash.len()).sum::<usize>()
        + view.binary_conflicts.len() * 64
}

/// Keeps what a device computed of a merge request whose fork or target its
/// person writes: whoever reads the request sees these changes as its own.
async fn keep_view(
    State(server): State<Server>,
    Extension(caller): Extension<Caller>,
    Path(id): Path<String>,
    Json(view): Json<KeptMrView>,
) -> Result<StatusCode, ApiError> {
    let mr = DeltaId::from_str(&id).map_err(|_| crate::bad_request("invalid merge request id"))?;
    let threads = {
        let index = server.shared.index.lock().await;
        [index.request_fork(mr), index.request_target(mr)]
    };
    let mut writes = false;
    for thread in threads.into_iter().flatten() {
        writes |= sqlx::query_scalar::<_, i64>(
            "SELECT 1 FROM threads t WHERE t.id = ?1 AND (t.owner_id = ?2
             OR EXISTS (SELECT 1 FROM thread_collaborators c WHERE c.thread_id = t.id AND c.user_id = ?2))",
        )
        .bind(id_bytes(thread.0))
        .bind(caller.user)
        .fetch_optional(server.db())
        .await?
        .is_some();
    }
    if !writes {
        return Err(crate::not_found());
    }
    server.shared.kept_mr_views.lock().await.keep(mr, view);
    Ok(StatusCode::NO_CONTENT)
}

/// The view kept of `request`, when it's of the request as the server
/// holds it: of its target's deltas while it's open, or once it no longer
/// is.
async fn kept_view(server: &Server, mr: DeltaId, target: ThreadId, open: bool) -> Option<Arc<KeptMrView>> {
    let kept = server.shared.kept_mr_views.lock().await.get(mr)?;
    let holds =
        if open { kept.open && kept.target_digest == server.shared.index.lock().await.thread_digest(target) } else { !kept.open };
    holds.then_some(kept)
}

/// `kept`'s changes, with whether `user` looked at each file as it is now.
async fn kept_details(server: &Server, user: UserId, mr: DeltaId, kept: &KeptMrView) -> Result<Value, Refused> {
    let marks: Vec<(String, String, i64)> = sqlx::query_as("SELECT path, hash, seen FROM seen WHERE user_id = ? AND mr_id = ?")
        .bind(user)
        .bind(mr.to_string())
        .fetch_all(server.db())
        .await?;
    let seen: HashSet<(&str, &str)> =
        marks.iter().filter(|(_, _, seen)| *seen != 0).map(|(path, hash, _)| (path.as_str(), hash.as_str())).collect();
    let files: Vec<silt_proto::view::MrFile> = kept
        .files
        .iter()
        .map(|(path, hash)| silt_proto::view::MrFile { path: path.clone(), seen: seen.contains(&(path.as_str(), hash.as_str())) })
        .collect();
    Ok(json!({
        "diff": kept.diff,
        "conflicts": kept.conflicts,
        "files": files,
        "binary_conflicts": kept.binary_conflicts,
    }))
}

impl From<Refused> for ApiError {
    fn from(Refused(status, message): Refused) -> Self {
        ApiError(status, ErrorReply::Invalid { message })
    }
}

async fn device_relay(
    State(server): State<Server>,
    Extension(caller): Extension<Caller>,
    Path(id): Path<String>,
    Json(body): Json<RelayRequest>,
) -> Result<Json<Value>, ApiError> {
    let capabilities = crate::devices::capabilities_of(server.db(), caller.device).await?;
    Ok(relay_from(&server, caller.user, Some(caller.device), capabilities, &id, body.command, body.when_back).await?)
}

/// A refusal as the web app reads one.
pub(crate) struct Refused(StatusCode, String);

impl IntoResponse for Refused {
    fn into_response(self) -> Response {
        let refusal = silt_proto::refusal_of(&self.1).or((self.0 == StatusCode::FORBIDDEN).then_some("not_granted"));
        (self.0, Json(json!({ "error": self.1, "refusal": refusal }))).into_response()
    }
}

impl From<ApiError> for Refused {
    fn from(ApiError(status, reply): ApiError) -> Self {
        let message = match reply {
            ErrorReply::Invalid { message } | ErrorReply::Forbidden { message } => message,
            ErrorReply::NotFound => "no such thread".into(),
            _ => "internal error".into(),
        };
        Self(status, message)
    }
}

impl From<crate::ServerError> for Refused {
    fn from(error: crate::ServerError) -> Self {
        ApiError::from(error).into()
    }
}

impl From<sqlx::Error> for Refused {
    fn from(error: sqlx::Error) -> Self {
        crate::ServerError::from(error).into()
    }
}

/// The thread `selector` names among those the person sees.
async fn thread_for(server: &Server, user: UserId, selector: &str) -> Result<ThreadId, Refused> {
    let viewer = server.viewer(user).await?;
    let ids = sqlx::query_scalar!("SELECT id FROM threads WHERE deleted_ms IS NULL").fetch_all(server.db()).await?;
    let found: Vec<ThreadId> = ids
        .iter()
        .map(|id| ThreadId(id_from(id)))
        .filter(|thread| thread.to_string().ends_with(selector) && viewer.sees_thread(*thread))
        .collect();
    match found.as_slice() {
        [thread] => Ok(*thread),
        [] => Err(Refused(StatusCode::NOT_FOUND, "no such thread".into())),
        _ => Err(Refused(StatusCode::BAD_REQUEST, "that names several threads".into())),
    }
}

/// The device running the thread's agent, if it's the person's own: only
/// they may run things on their machine (ADR 0026). The daemon checks too.
async fn runner(server: &Server, user: UserId, thread: ThreadId) -> Result<(DeviceId, String, bool, AgentReport), Refused> {
    let Some((device, online, report)) = server.shared.control.runs(thread).await else {
        return Err(Refused(StatusCode::CONFLICT, "no device runs an agent in this thread".into()));
    };
    let id = id_bytes(device.0);
    let owner = sqlx::query!(
        "SELECT d.name, d.user_id, u.name AS owner FROM devices d JOIN users u ON u.id = d.user_id WHERE d.id = ?",
        id
    )
    .fetch_optional(server.db())
    .await?
    .ok_or_else(|| Refused(StatusCode::CONFLICT, "the device running this thread's agent was signed out".into()))?;
    if owner.user_id != user.0 {
        return Err(Refused(
            StatusCode::FORBIDDEN,
            format!("{}'s agent runs on their machine; only they can direct it", owner.owner),
        ));
    }
    Ok((device, owner.name, online, report))
}

async fn relayed(
    server: &Server,
    browser: Browser,
    selector: &str,
    command: RemoteCommand,
    when_back: bool,
) -> Result<Json<Value>, Refused> {
    relay_from(server, browser.user, None, browser.capabilities, selector, command, when_back).await
}

/// Relays `command` from `user`, on their device `from` if not a browser,
/// and answers with what the daemon answers. A prompt for an offline device
/// waits for it when `when_back` says so.
async fn relay_from(
    server: &Server,
    user: UserId,
    from: Option<DeviceId>,
    capabilities: Capabilities,
    selector: &str,
    command: RemoteCommand,
    when_back: bool,
) -> Result<Json<Value>, Refused> {
    if let Err(needs) = capabilities.allow(&command) {
        return Err(Refused(StatusCode::FORBIDDEN, format!("this device may not {needs}; change that on the Devices page")));
    }
    let thread = thread_for(server, user, selector).await?;
    let (device, name, online, _) = runner(server, user, thread).await?;
    if from == Some(device) {
        return Err(Refused(StatusCode::CONFLICT, "the agent runs on this device".into()));
    }
    let queues = when_back && matches!(command, RemoteCommand::Prompt { .. } | RemoteCommand::Queue { .. });
    if !online && !queues {
        return Err(Refused(StatusCode::CONFLICT, format!("{name} is offline")));
    }
    let ttl = if online { ANSWER_WAIT } else { QUEUED_WAIT };
    let id = control::relay(server, Relay { device, thread, sender: user, from, capabilities, command, ttl }).await?;
    if !online {
        return Ok(Json(json!(format!("queued until {name} is back"))));
    }
    match control::answer_of(server, id, ANSWER_WAIT).await? {
        Some(answer) if answer.ok => Ok(Json(answer.data)),
        Some(answer) => Err(Refused(StatusCode::CONFLICT, answer.message)),
        None => Err(Refused(StatusCode::GATEWAY_TIMEOUT, format!("{name} didn't answer"))),
    }
}

/// How the thread's agent stands as its device last reported, shaped as a
/// daemon's live state.
pub(crate) async fn live(
    State(server): State<Server>,
    Extension(browser): Extension<Browser>,
    Path(id): Path<String>,
) -> Result<Json<Value>, Refused> {
    let thread = thread_for(&server, browser.user, &id).await?;
    let (agent, preset) = agent_of(&server, thread).await;
    Ok(Json(json!({
        "deltas": 0,
        "agent": agent,
        "preset": preset.unwrap_or_else(|| "ask_before_commands".into()),
        "sandbox": null,
    })))
}

/// The thread's agent as a page reads it, from the report of the online
/// device running it, and its preset: what `/live` answers, and what an
/// `agent` event carries (ADR 0203).
pub(crate) async fn agent_of(server: &Server, thread: ThreadId) -> (Option<Value>, Option<String>) {
    let report = server.shared.control.runs(thread).await.filter(|(_, online, _)| *online).map(|(_, _, report)| report);
    let preset = report.as_ref().map(|report| report.preset.clone()).filter(|preset| !preset.is_empty());
    let agent = report.map(|report| {
        json!({
            "agent": report.agent,
            "agent_id": report.agent_id,
            "state": report.state,
            "streaming": "",
            "thinking": "",
            "said_after": null,
            "permissions": report.permissions,
            "questions": report.questions,
            "sign_in": report.sign_in,
            "context": null,
            "error": null,
            "modes": null,
            "settings": [],
            "takes_images": false,
            "takes_files": false,
            "commands": [],
            "stoppable": [],
        })
    });
    (agent, preset)
}

#[derive(Deserialize)]
struct ContinueBody {
    device: String,
    agent: String,
    #[serde(default)]
    preset: Option<String>,
    #[serde(default)]
    mode: Option<String>,
}

/// Starts an agent in the thread on the person's chosen device, which takes
/// the thread over from wherever it ran: its checkout there, and the
/// conversation so far for the agent to go on from.
async fn continue_on(
    State(server): State<Server>,
    Extension(browser): Extension<Browser>,
    Path(id): Path<String>,
    Json(body): Json<ContinueBody>,
) -> Result<Json<Value>, Refused> {
    let thread = thread_for(&server, browser.user, &id).await?;
    let (device, name) = crate::devices::own_device(&server, browser.user, &body.device).await?;
    if let Some((running_on, true, report)) = server.shared.control.runs(thread).await
        && running_on != device
        && report.state.running()
    {
        return Err(Refused(
            StatusCode::CONFLICT,
            format!("{} runs in this thread elsewhere; stop it there first", report.agent),
        ));
    }
    if !server.shared.control.heard(device).await.0 {
        return Err(Refused(StatusCode::CONFLICT, format!("{name} is offline")));
    }
    let command = RemoteCommand::Start { agent: body.agent, preset: body.preset, mode: body.mode };
    if let Err(needs) = browser.capabilities.allow(&command) {
        return Err(Refused(StatusCode::FORBIDDEN, format!("this phone may not {needs}; change that on the Devices page")));
    }
    let relay =
        Relay { device, thread, sender: browser.user, from: None, capabilities: browser.capabilities, command, ttl: ANSWER_WAIT };
    let id = control::relay(&server, relay).await?;
    match control::answer_of(&server, id, ANSWER_WAIT).await? {
        Some(answer) if answer.ok => Ok(Json(answer.data)),
        Some(answer) => Err(Refused(StatusCode::CONFLICT, answer.message)),
        None => Err(Refused(StatusCode::GATEWAY_TIMEOUT, format!("{name} didn't answer"))),
    }
}

#[derive(Deserialize)]
struct PromptBody {
    text: String,
    #[serde(default)]
    plan: bool,
    #[serde(default)]
    attachments: Vec<Value>,
    #[serde(default)]
    when_back: bool,
}

async fn prompt(
    State(server): State<Server>,
    Extension(browser): Extension<Browser>,
    Path(id): Path<String>,
    Json(body): Json<PromptBody>,
) -> Result<Json<Value>, Refused> {
    if !body.attachments.is_empty() {
        return Err(Refused(StatusCode::BAD_REQUEST, "attach files from the machine running the agent".into()));
    }
    relayed(&server, browser, &id, RemoteCommand::Prompt { text: body.text, plan: body.plan }, body.when_back).await
}

#[derive(Deserialize)]
struct TextBody {
    text: String,
    #[serde(default)]
    when_back: bool,
}

async fn steer(
    State(server): State<Server>,
    Extension(browser): Extension<Browser>,
    Path(id): Path<String>,
    Json(body): Json<TextBody>,
) -> Result<Json<Value>, Refused> {
    relayed(&server, browser, &id, RemoteCommand::Steer { text: body.text }, false).await
}

async fn enqueue(
    State(server): State<Server>,
    Extension(browser): Extension<Browser>,
    Path(id): Path<String>,
    Json(body): Json<TextBody>,
) -> Result<Json<Value>, Refused> {
    relayed(&server, browser, &id, RemoteCommand::Queue { text: body.text }, body.when_back).await
}

async fn cancel(
    State(server): State<Server>,
    Extension(browser): Extension<Browser>,
    Path(id): Path<String>,
) -> Result<Json<Value>, Refused> {
    relayed(&server, browser, &id, RemoteCommand::Cancel, false).await
}

async fn interrupt(
    State(server): State<Server>,
    Extension(browser): Extension<Browser>,
    Path(id): Path<String>,
) -> Result<Json<Value>, Refused> {
    relayed(&server, browser, &id, RemoteCommand::Interrupt, false).await
}

async fn stop(
    State(server): State<Server>,
    Extension(browser): Extension<Browser>,
    Path(id): Path<String>,
) -> Result<Json<Value>, Refused> {
    relayed(&server, browser, &id, RemoteCommand::Stop, false).await
}

#[derive(Deserialize)]
struct AnswerBody {
    id: u64,
    #[serde(default)]
    option: Option<String>,
}

async fn answer(
    State(server): State<Server>,
    Extension(browser): Extension<Browser>,
    Path(id): Path<String>,
    Json(body): Json<AnswerBody>,
) -> Result<Json<Value>, Refused> {
    relayed(&server, browser, &id, RemoteCommand::Answer { id: body.id, option: body.option }, false).await
}

#[derive(Deserialize)]
struct ReplyBody {
    id: u64,
    /// Each field's chosen values; none declines the question.
    #[serde(default)]
    answers: Option<std::collections::BTreeMap<String, Vec<String>>>,
}

async fn reply(
    State(server): State<Server>,
    Extension(browser): Extension<Browser>,
    Path(id): Path<String>,
    Json(body): Json<ReplyBody>,
) -> Result<Json<Value>, Refused> {
    let answers = body.answers.map(|answers| answers.into_iter().collect());
    relayed(&server, browser, &id, RemoteCommand::Reply { id: body.id, answers }, false).await
}

#[derive(Deserialize)]
struct PresetBody {
    preset: String,
}

async fn preset(
    State(server): State<Server>,
    Extension(browser): Extension<Browser>,
    Path(id): Path<String>,
    Json(body): Json<PresetBody>,
) -> Result<Json<Value>, Refused> {
    relayed(&server, browser, &id, RemoteCommand::Preset { preset: body.preset }, false).await
}

#[derive(Deserialize)]
struct ModeBody {
    mode: String,
}

async fn mode(
    State(server): State<Server>,
    Extension(browser): Extension<Browser>,
    Path(id): Path<String>,
    Json(body): Json<ModeBody>,
) -> Result<Json<Value>, Refused> {
    relayed(&server, browser, &id, RemoteCommand::Mode { mode: body.mode }, false).await
}

#[derive(Deserialize)]
struct SettingBody {
    id: String,
    value: String,
}

async fn setting(
    State(server): State<Server>,
    Extension(browser): Extension<Browser>,
    Path(id): Path<String>,
    Json(body): Json<SettingBody>,
) -> Result<Json<Value>, Refused> {
    relayed(&server, browser, &id, RemoteCommand::Setting { id: body.id, value: body.value }, false).await
}

#[derive(Deserialize)]
struct SignInBody {
    method: String,
}

/// Signs the thread's agent in on its device (ADR 0056).
async fn sign_in(
    State(server): State<Server>,
    Extension(browser): Extension<Browser>,
    Path(id): Path<String>,
    Json(body): Json<SignInBody>,
) -> Result<Json<Value>, Refused> {
    relayed(&server, browser, &id, RemoteCommand::SignIn { method: body.method }, false).await
}

#[derive(Deserialize)]
struct SignInCodeBody {
    code: String,
}

async fn sign_in_code(
    State(server): State<Server>,
    Extension(browser): Extension<Browser>,
    Path(id): Path<String>,
    Json(body): Json<SignInCodeBody>,
) -> Result<Json<Value>, Refused> {
    relayed(&server, browser, &id, RemoteCommand::SignInCode { code: body.code }, false).await
}

async fn sign_in_cancel(
    State(server): State<Server>,
    Extension(browser): Extension<Browser>,
    Path(id): Path<String>,
) -> Result<Json<Value>, Refused> {
    relayed(&server, browser, &id, RemoteCommand::SignInCancel, false).await
}
