//! The web UI's server (ADR 0011): the built `web/` app and a JSON API on
//! 127.0.0.1, guarded by a per-start token and a `Host` check. Every API
//! call becomes a socket [`Request`], so the UI and the CLI share one path.

use std::collections::{HashMap, HashSet};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::body::Body;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{DefaultBodyLimit, MatchedPath, Path, Query, Request as HttpRequest, State};
use axum::http::{StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response as HttpResponse};
use axum::routing::{delete, get, post, put};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::json;
use tokio::sync::{broadcast, mpsc, oneshot};

use crate::protocol::{
    BusEvent, BusSubscription, CommentOn, DictationPlan, Request, Response, ScribeTake, SearchFilters, VoiceSettings, VoiceWhere,
};
use crate::voice::{self, Voice};

#[derive(Clone)]
pub(crate) struct Web {
    /// The ways into the daemon's sides (ADR 0169).
    doors: crate::route::Doors,
    /// Set on the network listener's copy: requests come from paired
    /// phones, each checked against what it may do (ADR 0112).
    lan: Option<Arc<crate::lan::Shared>>,
    bus: broadcast::Sender<BusEvent>,
    /// The thread listing last sent, while nothing announced a change.
    listing: Arc<crate::listing::Listing>,
    /// The person's themes, read here rather than in a turn of the core:
    /// the page itself is served with one (ADR 0169).
    themes: Arc<crate::front::Themes>,
    token: String,
    port: u16,
    codes: OneTimeCodes,
    voice: Arc<Voice>,
    /// The CDN files artifacts load through Silt, when the person turned
    /// that on (ADR 0071).
    vendor: Arc<silt_vendor::Vendor>,
    /// What each frame key opens (ADR 0074).
    frames: Arc<Mutex<crate::frames::FrameKeys>>,
    /// Each room socket's way to its browser, by peer (ADR 0081).
    room_peers: Arc<Mutex<HashMap<String, mpsc::Sender<String>>>>,
    /// Each server's one socket for every view's room here.
    room_mux: crate::room_mux::Upstreams,
    /// Merge requests' diffs as last shown, cut into their files, for the
    /// pages of them asked for after (ADR 0193).
    mr_diffs: Arc<Mutex<MrDiffs>>,
}

/// A merge request's diff, by the request and what it leaves out, and when
/// it was made.
type MrDiffs = HashMap<(String, bool, bool), (Instant, Arc<silt_proto::view::SplitDiff>)>;

/// How long a merge request's diff answers its pages; its details make it
/// again each time they're asked for.
const MR_DIFF_FOR: Duration = Duration::from_secs(30);

/// Codes that each stand in for the token once, shortly. Shared between the
/// daemon, which hands them out, and the web server, which trades them in.
type OneTimeCodes = Arc<Mutex<HashMap<String, Instant>>>;

/// The most a page's save or added file may send: the largest asset, as base64.
const PAGE_FILE_BODY_BYTES: usize = 28 << 20;

/// How long a one-time code may wait for its browser.
const CODE_TTL: Duration = Duration::from_secs(60);

/// The web UI's address and token as a stopping daemon left them, for the
/// next to serve on, so pages open on it follow a restart. Kept in a file
/// of the data dir, never in the environment, which agents would inherit.
#[derive(Debug, PartialEq, Eq, serde::Serialize, Deserialize)]
pub(crate) struct KeptWeb {
    port: u16,
    token: String,
}

const KEPT_WEB_FILE: &str = "web-kept.json";

/// A daemon that starts long after one stopped has no pages to follow it.
const KEPT_WEB_FOR: Duration = Duration::from_secs(10 * 60);

/// Leaves `web`'s address for the next daemon.
pub(crate) fn keep(data_dir: &std::path::Path, web: &WebInfo) -> std::io::Result<()> {
    let kept = KeptWeb { port: web.port, token: web.token.clone() };
    silt_os::write_private(&data_dir.join(KEPT_WEB_FILE), &serde_json::to_vec(&kept).map_err(std::io::Error::other)?)
}

/// What the daemon before this one left, once: the file goes either way.
pub(crate) fn take_kept(data_dir: &std::path::Path) -> Option<KeptWeb> {
    let path = data_dir.join(KEPT_WEB_FILE);
    let age = std::fs::metadata(&path).ok()?.modified().ok()?.elapsed().unwrap_or_default();
    let bytes = std::fs::read(&path).ok();
    let _ = std::fs::remove_file(&path);
    bytes.filter(|_| age < KEPT_WEB_FOR).and_then(|bytes| serde_json::from_slice(&bytes).ok())
}

/// A running web UI.
#[derive(Clone)]
pub(crate) struct WebInfo {
    pub(crate) port: u16,
    pub(crate) token: String,
    codes: OneTimeCodes,
    web: Web,
}

impl std::fmt::Debug for WebInfo {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("WebInfo").field("port", &self.port).finish_non_exhaustive()
    }
}

impl WebInfo {
    pub(crate) fn url(&self, project: Option<&std::path::Path>) -> String {
        format!("http://127.0.0.1:{}/{}#token={}", self.port, project_query(project), self.token)
    }

    /// A URL for a browser's command line, which other users can read: it
    /// carries a code the page trades for the token once, within a minute.
    pub(crate) fn one_time_url(&self, project: Option<&std::path::Path>) -> String {
        let code = uuid::Uuid::new_v4().simple().to_string();
        let mut codes = self.codes.lock().expect("lock");
        codes.retain(|_, made| made.elapsed() < CODE_TTL);
        codes.insert(code.clone(), Instant::now());
        format!("http://127.0.0.1:{}/{}#code={code}", self.port, project_query(project))
    }
}

/// `?project=<clone>`, so the UI opens on a new thread in it (ADR 0044).
fn project_query(project: Option<&std::path::Path>) -> String {
    let Some(project) = project else {
        return String::new();
    };
    let encoded: String = project
        .to_string_lossy()
        .bytes()
        .map(|byte| match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'/' => char::from(byte).to_string(),
            _ => format!("%{byte:02X}"),
        })
        .collect();
    format!("?project={encoded}")
}

/// Starts the web server on 127.0.0.1: where the daemon before this one
/// served when it `kept` that, else on `SILT_WEB_PORT` or any free port.
pub(crate) async fn start(
    doors: crate::route::Doors,
    bus: broadcast::Sender<BusEvent>,
    listing: Arc<crate::listing::Listing>,
    themes: Arc<crate::front::Themes>,
    kept: Option<KeptWeb>,
) -> std::io::Result<WebInfo> {
    let port = std::env::var("SILT_WEB_PORT").ok().and_then(|port| port.parse().ok()).unwrap_or(0);
    let listener = match &kept {
        Some(kept) => match tokio::net::TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], kept.port))).await {
            Ok(listener) => listener,
            Err(_) => tokio::net::TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], port))).await?,
        },
        None => tokio::net::TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], port))).await?,
    };
    let port = listener.local_addr()?.port();
    let token = kept.map_or_else(|| uuid::Uuid::new_v4().simple().to_string(), |kept| kept.token);
    let codes = OneTimeCodes::default();
    let web = Web {
        doors,
        lan: None,
        bus,
        listing,
        themes,
        token: token.clone(),
        port,
        codes: codes.clone(),
        voice: Arc::new(Voice::new()),
        vendor: Arc::new(silt_vendor::Vendor::new(&crate::paths::data_dir().join("vendor"))),
        frames: Arc::default(),
        room_peers: Arc::default(),
        room_mux: Arc::default(),
        mr_diffs: Arc::default(),
    };
    let api = api_routes()
        .route("/api/threads/{id}/agent/sign-in/copilot", post(copilot_sign_in))
        .layer(middleware::from_fn_with_state(web.clone(), authenticate))
        .layer(middleware::from_fn(time_request));
    let app = api
        .route("/api/exchange", post(exchange))
        // An artifact's frame has an opaque origin and no token; this serves
        // only pinned files of the CDN allowlist.
        .route("/vendor/{host}/{*path}", get(vendor_file))
        // A frame has no token either: its key is the whole permission, and
        // serves only its own version (ADR 0074).
        // A theme's fonts, which its CSS loads with no token (ADR 0099); only
        // faces of the person's current themes.
        .route("/theme-fonts/{id}/{file}", get(theme_font))
        // An authorization server's redirect carries no token: its `state`,
        // made for one sign-in, is the whole permission (ADR 0224).
        .route("/oauth/callback", get(oauth_callback))
        .route("/f/{key}/", get(serve_frame))
        .route("/f/{key}/{*path}", get(frame_file))
        .fallback(asset)
        .layer(middleware::from_fn_with_state(web.clone(), local_host_only))
        .with_state(web.clone());
    tokio::spawn(async move {
        if let Err(error) = axum::serve(listener, app).await {
            tracing::warn!(%error, "the web UI stopped");
        }
    });
    Ok(WebInfo { port, token, codes, web })
}

impl WebInfo {
    /// The app as the network listener serves it to paired phones: the same
    /// API, behind each phone's session and what it may do (ADR 0112).
    pub(crate) fn lan_router(&self, shared: Arc<crate::lan::Shared>) -> Router {
        let web = Web { lan: Some(shared.clone()), ..self.web.clone() };
        api_routes()
            .route("/api/lan/me", get(lan_me))
            .route("/api/lan/push", post(lan_push).delete(lan_unpush))
            .route("/api/lan/switch", post(lan_switch))
            .layer(middleware::from_fn_with_state(web.clone(), phone_authenticate))
            .route("/vendor/{host}/{*path}", get(vendor_file))
            .route("/theme-fonts/{id}/{file}", get(theme_font))
            .route("/f/{key}/", get(serve_frame))
            .route("/f/{key}/{*path}", get(frame_file))
            .fallback(asset)
            .with_state(web)
            .merge(crate::lan::routes::pair_routes(shared.clone()))
            .layer(middleware::from_fn_with_state(shared, crate::lan::routes::known_host))
    }
}

/// The API, for the loopback listener and the network one, each behind
/// its own authentication.
fn api_routes() -> Router<Web> {
    Router::new()
        .route("/api/events", get(events_socket))
        .route("/api/rooms", get(rooms_socket))
        .route("/api/status", get(status))
        .route("/api/threads", get(threads))
        .route("/api/threads/{id}/history", get(history))
        .route("/api/threads/{id}/history/{index}/image", get(history_image))
        .route("/api/threads/{id}/show", get(show))
        .route("/api/threads/{id}/turns", get(turns))
        .route("/api/threads/{id}/opened", get(opened))
        .route("/api/threads/{id}/opened/files", get(opened_files))
        .route("/api/threads/{id}/unwritten", get(unwritten))
        .route("/api/threads/{id}/commits", get(commits))
        .route("/api/threads/{id}/waiting", get(waiting))
        .route("/api/threads/{id}/behind", get(files_behind))
        .route("/api/threads/{id}/handoff", get(handoff).post(hand_off))
        .route("/api/threads/{id}/handoff/stop", post(stop_handoff))
        .route("/api/threads/{id}/computer", get(computer).post(computer_control))
        .route("/api/threads/{id}/computer/frame", get(computer_frame))
        .route("/api/host-desktop", get(host_desktop))
        .route("/api/host-desktop/asks/{id}", post(host_answer))
        .route("/api/threads/{id}/computer/input", post(computer_input))
        .route("/api/graph", get(graph))
        .route("/api/threads/{id}/diff", get(diff))
        .route("/api/threads/{id}/diff/stats", get(diff_stats))
        .route("/api/threads/{id}/diff/turns", get(diff_turns))
        .route("/api/threads/{id}/seen", get(thread_seen).put(mark_thread_seen))
        .route("/api/threads/{id}/comments", get(comments).post(add_comment))
        .route("/api/threads/{id}/comments/sent", post(comments_sent))
        .route("/api/threads/{id}/comments/anchor", post(anchor_lines))
        .route("/api/threads/{id}/comments/place", post(place_anchors))
        .route("/api/threads/{id}/comments/{comment}/resolve", post(resolve_comment))
        .route("/api/threads/{id}/comments/{comment}/replies", post(reply))
        .route("/api/search", get(search))
        .route("/api/threads/{id}/replica", get(replica).post(browser_deltas))
        .route("/api/threads/{id}/git/{oid}", get(git_text))
        .route("/api/threads/{id}/artifacts/{blob}", get(artifact_content))
        .route("/api/threads/{id}/blobs/{blob}", get(thread_blob))
        .route("/api/threads/{id}/blobs/{blob}/state", get(thread_blob_state))
        // A prompt's file, streamed to disk with no limit (ADR 0121).
        .route("/api/uploads", post(upload).layer(DefaultBodyLimit::disable()))
        .route("/api/threads/{id}/artifacts/{artifact}/frame", post(make_frame))
        .route("/api/threads/{id}/artifacts/{artifact}/grants", get(artifact_grants).put(set_artifact_grant))
        .route("/api/threads/{id}/artifacts/{artifact}/data", post(page_data))
        .route(
            "/api/threads/{id}/artifacts/{artifact}/publish",
            post(publish_artifact).layer(DefaultBodyLimit::max(PAGE_FILE_BODY_BYTES)),
        )
        .route("/api/threads/{id}/viewer", get(page_viewer))
        .route("/api/artifacts", get(artifact_listing))
        .route("/api/threads/{id}/artifacts/{artifact}/thumbnail", get(artifact_thumbnail))
        .route("/api/threads/{id}/artifacts/{artifact}/pin", axum::routing::put(pin_artifact))
        .route("/api/threads/{id}/artifacts/{artifact}/archive", axum::routing::put(archive_artifact))
        .route("/api/threads/{id}/artifacts/{artifact}/files", post(page_files))
        .route("/api/threads/{id}/artifacts/{artifact}/doc", post(doc_data))
        .route("/api/threads/{id}/artifacts/{artifact}/mcp", post(page_mcp))
        .route("/api/page-connectors", get(page_connectors).put(set_page_connectors))
        .route("/api/page-connectors/import", post(import_page_connectors))
        .route("/api/page-connectors/{name}/tools", get(connector_tools))
        .route("/api/page-connectors/{name}/secret", put(set_connector_secret))
        .route("/api/mcp-servers", get(mcp_servers_list))
        .route("/api/mcp-servers/probe", post(mcp_server_probe))
        .route("/api/mcp-servers/importable", get(mcp_server_importable))
        .route("/api/mcp-servers/{name}", put(mcp_server_put).delete(mcp_server_remove))
        .route("/api/mcp-servers/{name}/tools", get(connector_tools))
        .route("/api/mcp-servers/{name}/secret", put(set_connector_secret))
        .route("/api/mcp-servers/{name}/sign-in", post(mcp_server_sign_in))
        .route("/api/mcp-servers/{name}/sign-out", post(mcp_server_sign_out))
        .route("/api/mcp-proposals", get(mcp_proposals))
        .route("/api/mcp-proposals/{id}", post(mcp_proposal_answer))
        .route("/api/threads/{id}/mcp-missing", get(mcp_servers_missing))
        .route("/api/threads/{id}/artifacts/{artifact}/sheet", post(sheet_data))
        .route("/api/threads/{id}/artifacts/{artifact}/sheet.xlsx", get(sheet_xlsx))
        .route(
            "/api/threads/{id}/artifacts/{artifact}/assets",
            post(page_assets).layer(DefaultBodyLimit::max(PAGE_FILE_BODY_BYTES)),
        )
        .route("/api/threads/{id}/artifacts/{artifact}/sample", post(sample))
        .route("/api/threads/{id}/artifacts/{artifact}/versions", post(save_edited_version))
        .route("/api/threads/{id}/artifacts/{artifact}/assets/{asset}", get(page_asset_content))
        .route(
            "/api/threads/{id}/artifacts/{artifact}/pdf",
            post(artifact_pdf).layer(DefaultBodyLimit::max(PAGE_FILE_BODY_BYTES)),
        )
        .route("/api/threads/{id}/artifacts/{artifact}/sample/{ask}/tools/{call}", post(sample_tool_result))
        .route("/api/threads/{id}/artifacts/{artifact}/sample/{ask}/stop", post(stop_sample))
        .route("/api/threads/{id}/live", get(live))
        .route("/api/threads/{id}/presence", post(presence))
        .route("/api/agents", get(agents))
        .route("/api/agents/start", post(agent_start).layer(DefaultBodyLimit::max(PROMPT_BODY_BYTES)))
        .route("/api/agents/{agent}/usage", get(agent_usage))
        .route("/api/usage", get(usage_overview))
        .route("/api/threads/{id}/usage", get(thread_usage))
        .route("/api/usage/prices", get(usage_prices).put(set_usage_prices))
        .route("/api/clones/branches", get(branches))
        .route("/api/cloud", get(cloud_launches).post(cloud_start))
        .route("/api/cloud/antigravity", post(antigravity_remote_start))
        .route("/api/threads/{id}/cloud/send", post(cloud_send))
        .route("/api/cloud/calls", get(cloud_calls))
        .route("/api/cloud/calls/{id}/answer", post(cloud_answer))
        .route("/api/projects", get(projects).post(add_clone))
        .route("/api/org", get(org))
        .route("/api/org/change", post(org_change))
        .route("/api/org/sync/preview", post(sync_lowering))
        .route("/api/org/people", get(people).post(people_change))
        .route("/api/org/leave", post(leave_org))
        .route("/api/threads/{id}/artifacts/{artifact}/publish-to-server", post(publish_to_server))
        .route("/api/me/notifications", get(notification_settings).put(notification_setting))
        .route("/api/devices", get(devices))
        .route("/api/pair", post(pair_phone))
        .route("/api/threads/{id}/links", get(thread_links).post(thread_link))
        .route("/api/threads/{id}/links/{link}/revoke", post(thread_link_revoke))
        .route("/api/devices/{id}", axum::routing::patch(device_change))
        .route("/api/devices/{id}/revoke", post(device_revoke))
        .route("/api/threads/{id}/state", axum::routing::patch(thread_state))
        .route("/api/projects/clone", post(clone_project))
        .route("/api/projects/new", post(new_project))
        .route("/api/projects/multi", post(make_multi_project).put(set_multi_members))
        .route("/api/projects/multi/folder", put(set_multi_folder))
        .route("/api/found", get(found_folders))
        .route("/api/found/import", post(import_found))
        .route("/api/folders", get(subfolders))
        .route("/api/projects/home", axum::routing::put(project_home))
        .route("/api/projects/record-limit", get(record_limit).put(set_record_limit))
        .route("/api/large-scans", get(large_scans))
        .route("/api/large-scans/ignore", post(ignore_large_scan))
        .route("/api/large-scans/dismiss", post(dismiss_large_scan))
        .route("/api/large-scans/warn-again", post(warn_again))
        .route("/api/chats/settings", get(chat_settings).put(set_chat_settings))
        .route("/api/models", get(models))
        .route("/api/models/pull", post(model_pull))
        .route("/api/models/set", post(model_set))
        .route("/api/models/search", get(model_search))
        .route("/api/models/files", get(model_files))
        .route("/api/models/runtime", post(runtime_pull))
        .route("/api/update", get(update))
        .route("/api/update/check", post(update_check))
        .route("/api/update/branch", post(update_branch))
        .route("/api/update/source", post(update_source))
        .route("/api/update/start", post(update_start))
        .route("/api/update/restart", post(update_restart))
        .route("/api/daemon", get(daemon_view))
        .route("/api/daemon/restart", post(daemon_restart).delete(daemon_restart_cancel))
        .route("/api/models/{id}", delete(model_remove))
        .route("/api/threads/{id}/erase", post(thread_erase))
        .route("/api/workspaces", get(workspaces).put(set_workspaces))
        .route("/api/accounts", get(accounts).put(set_accounts))
        .route("/api/accounts/{agent}/{name}/key", axum::routing::put(set_account_key))
        .route("/api/accounts/{agent}/{name}/sign-in", post(account_sign_in))
        .route("/api/accounts/{agent}/{name}/sign-in/code", post(account_sign_in_code))
        .route("/api/accounts/{agent}/{name}/sign-in/cancel", post(account_sign_in_cancel))
        .route("/api/credentials", get(credentials))
        .route("/api/design-systems", get(design_systems))
        .route("/api/design-systems/catalog", get(design_catalog))
        .route("/api/design-systems/system", get(design_system))
        .route("/api/design-systems/asset", get(design_asset))
        .route("/api/design-systems/start", post(design_start))
        .route("/api/design-systems/keep", post(keep_design_system))
        .route("/api/threads/{id}/design-system", get(thread_design))
        .route("/api/artifact-settings", get(artifact_settings).put(set_artifact_settings))
        .route("/api/network-settings", get(network_settings).put(set_network_settings))
        .route("/api/storage", get(storage).put(set_storage))
        .route("/api/storage/kept", get(storage_kept))
        .route("/api/logs", get(logs_view))
        .route("/api/logs/report", get(logs_report))
        .route("/api/client-log", post(client_log))
        .route("/api/storage/evict", post(evict))
        .route("/api/memory", get(memory_overview))
        .route("/api/memory/store", get(memory_of).put(set_memory).delete(forget_memory))
        .route("/api/memory/move", post(move_memory))
        .route("/api/memory/settings", get(memory_settings).put(set_memory_settings))
        .route("/api/memory/copilot", put(set_copilot_memory))
        .route("/api/memory/copilot/send", post(send_copilot_memory))
        .route("/api/themes", get(themes))
        .route("/api/themes/detail", get(theme_detail))
        .route("/api/themes/css", get(theme_css))
        .route("/api/themes/import", post(import_theme).layer(DefaultBodyLimit::max(THEME_BODY_BYTES)))
        .route("/api/themes/duplicate", post(duplicate_theme))
        .route("/api/appearance", put(set_appearance))
        .route("/api/projects/design-systems", get(project_design_systems).put(set_project_design_system))
        .route("/api/workspaces/assign", post(assign_project))
        .route("/api/threads/{id}/make-project", post(make_project))
        .route("/api/threads/{id}/agent/prompt", post(agent_prompt).layer(DefaultBodyLimit::max(PROMPT_BODY_BYTES)))
        .route("/api/threads/{id}/agent/cancel", post(agent_cancel))
        .route("/api/threads/{id}/agent/interrupt", post(agent_interrupt))
        .route("/api/threads/{id}/agent/tasks/{call}/stop", post(agent_stop_task))
        .route("/api/threads/{id}/agent/answer", post(agent_answer))
        .route("/api/threads/{id}/agent/reply", post(agent_reply))
        .route("/api/threads/{id}/agent/escalation", post(agent_escalation))
        .route("/api/threads/{id}/agent/judge", post(agent_judge))
        .route("/api/threads/{id}/agent/sign-in", post(agent_sign_in))
        .route("/api/threads/{id}/agent/sign-in/code", post(agent_sign_in_code))
        .route("/api/threads/{id}/agent/sign-in/cancel", post(agent_sign_in_cancel))
        .route("/api/threads/{id}/agent/stop", post(agent_stop))
        .route("/api/threads/{id}/agent/steer", post(agent_steer).layer(DefaultBodyLimit::max(PROMPT_BODY_BYTES)))
        .route("/api/threads/{id}/agent/preset", post(agent_preset))
        .route("/api/threads/{id}/agent/sandbox", post(agent_sandbox))
        .route("/api/threads/{id}/agent/computer", post(agent_computer))
        .route("/api/threads/{id}/agent/mode", post(agent_mode))
        .route("/api/threads/{id}/agent/setting", post(agent_setting))
        .route("/api/threads/{id}/queue", get(queue).post(queue_add))
        .route("/api/threads/{id}/queue/{item}", put(queue_edit).delete(queue_remove))
        .route("/api/threads/{id}/queue/{item}/move", post(queue_move))
        .route("/api/threads/{id}/queue/{item}/send", post(queue_send))
        .route("/api/inbox", get(inbox))
        .route("/api/inbox/read", post(inbox_read))
        .route("/api/approvals", get(approvals))
        .route("/api/approvals/{id}", post(approval_answer))
        .route("/api/grants/{id}", delete(grant_revoke))
        .route("/api/threads/{thread}/folders", delete(folder_revoke))
        .route("/api/threads/{id}/access", get(access))
        .route("/api/threads/{id}/devices/release", post(release_device))
        .route("/api/plugins", get(plugins))
        .route("/api/plugins/{name}", delete(plugin_remove))
        .route("/api/plugins/{id}/workspaces/{workspace}", put(plugin_turn))
        .route("/api/plugins/{id}/rules", put(plugin_rule))
        .route("/api/plugins/{id}/settings", put(plugin_set))
        .route("/api/plugins/{id}/environments/{name}", put(plugin_environment))
        .route("/api/publishers/{publisher}", put(plugin_trust))
        .route("/api/plugins/preview", post(plugin_preview))
        .route("/api/plugins/check", post(plugin_check))
        .route("/api/plugins/{id}/update", post(plugin_update))
        .route("/api/plugins/{id}/activity", get(plugin_activity))
        .route("/api/plugins/add", post(plugin_add))
        .route("/api/mrs", get(merge_requests))
        .route("/api/asks", get(asks))
        .route("/api/asks/{ask}/stop", post(ask_stop))
        .route("/api/asks/{ask}/take", post(ask_take))
        .route("/api/research", get(research_list).post(research_start))
        .route("/api/research/search", get(research_search))
        .route("/api/research/{id}/approve", post(research_approve))
        .route("/api/research/{id}/revise", post(research_revise))
        .route("/api/research/{id}/steer", post(research_steer))
        .route("/api/research/{id}/synthesize", post(research_synthesize))
        .route("/api/research/{id}/retry", post(research_retry_worker))
        .route("/api/research/{id}/stop", post(research_stop))
        .route("/api/research/{id}/save", post(research_save_to_repo))
        .route("/api/mrs/{id}", get(merge_request))
        .route("/api/mrs/{id}/diff", get(mr_diff_file))
        .route("/api/mrs/{id}/diff/stats", get(mr_diff_stats))
        .route("/api/mrs/{id}/approve", post(approve))
        .route("/api/mrs/{id}/decline", post(decline))
        .route("/api/mrs/{id}/request-changes", post(mr_request_changes))
        .route("/api/mrs/{id}/seen", put(mr_seen))
        .route("/api/mrs/{id}/guide", post(mr_guide))
        .route("/api/threads/{id}", delete(thread_purge))
        .route("/api/threads/{id}/fork", post(fork))
        .route("/api/threads/{id}/resume", post(resume))
        .route("/api/threads/{id}/pull", post(pull))
        .route("/api/threads/{id}/revert", post(revert))
        .route("/api/threads/{id}/turns/{turn}/unrestorable", get(unrestorable))
        .route("/api/threads/{id}/record", post(record))
        .route("/api/threads/{id}/recording", get(recording))
        .route("/api/threads/{id}/record/stop", post(stop_recording))
        .route("/api/threads/{id}/mrs", post(mr_create))
        .route("/api/threads/{id}/visibility", post(visibility))
        .route("/api/threads/{id}/share", post(share))
        .route("/api/threads/{id}/trash", post(thread_delete))
        .route("/api/threads/{id}/restore", post(thread_restore))
        .route("/api/threads/{id}/files/history", get(file_history))
        .route("/api/threads/{id}/files/at", get(file_at))
        .route("/api/threads/{id}/in-flight", get(in_flight))
        .route("/api/threads/{id}/search", get(thread_search))
        .route("/api/trash", get(trash))
        .route("/api/voice", get(voice_status))
        .route("/api/voice/model", post(voice_model))
        .route("/api/voice/dictate", get(voice_dictate))
        .route("/api/voice/token", post(voice_token))
        .route("/api/voice/settings", get(voice_settings).put(set_voice_settings))
        .route("/api/voice/key", put(set_voice_key))
        .route("/api/local-web", get(local_web_settings).put(set_local_web_settings))
        .route("/api/local-web/key", put(set_local_web_key))
        .route("/api/lan", get(lan_status).put(lan_turn).patch(lan_configure))
        .route("/api/lan/pair", post(lan_pair))
        .route("/api/lan/asks/{id}", post(lan_answer))
        .route("/api/lan/phones/{id}", axum::routing::patch(lan_phone_change))
        .route("/api/lan/phones/{id}/revoke", post(lan_phone_revoke))
        .route("/api/lan/forget", post(lan_forget))
}

#[derive(Deserialize)]
struct Exchange {
    code: String,
}

/// Settings › Logs (ADR 0173), read from the log's files rather than asked
/// of the daemon's sides: it answers while they're stuck.
async fn logs_view() -> HttpResponse {
    let logs = crate::paths::logs_dir();
    match tokio::task::spawn_blocking(move || crate::log_files::summary(&logs)).await {
        Ok(Ok(view)) => Json(view).into_response(),
        Ok(Err(error)) => Failed { status: StatusCode::INTERNAL_SERVER_ERROR, message: unreadable_log(&error) }.into_response(),
        Err(error) => Failed { status: StatusCode::INTERNAL_SERVER_ERROR, message: error.to_string() }.into_response(),
    }
}

/// Why the log couldn't be read, saying so when another program holds it
/// open, which only Windows refuses a read for: the page then says to close
/// it.
fn unreadable_log(error: &std::io::Error) -> String {
    const ACCESS_DENIED: i32 = 5;
    const SHARING_VIOLATION: i32 = 32;
    let held_open = cfg!(windows) && matches!(error.raw_os_error(), Some(ACCESS_DENIED | SHARING_VIOLATION));
    if held_open {
        format!("couldn't read the daemon's log: another program holds it open ({error})")
    } else {
        format!("couldn't read the daemon's log: {error}")
    }
}

/// The report `silt daemon logs --report` writes, as a download.
async fn logs_report() -> HttpResponse {
    let data = crate::paths::data_dir();
    let made = tokio::task::spawn_blocking(move || -> std::io::Result<(String, Vec<u8>)> {
        let into = tempfile::tempdir()?;
        let redaction = crate::log_files::Redaction::here(&data);
        let report = crate::log_files::write_report(&data, into.path(), crate::log_files::REPORT_RUNS, &redaction)?;
        let name = report.path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
        Ok((name, std::fs::read(&report.path)?))
    })
    .await;
    match made {
        Ok(Ok((name, bytes))) => (
            [
                (header::CONTENT_TYPE, "application/zip".to_owned()),
                (header::CONTENT_DISPOSITION, format!("attachment; filename=\"{name}\"")),
            ],
            bytes,
        )
            .into_response(),
        Ok(Err(error)) => {
            Failed { status: StatusCode::INTERNAL_SERVER_ERROR, message: format!("couldn't write the report: {error}") }
                .into_response()
        }
        Err(error) => Failed { status: StatusCode::INTERNAL_SERVER_ERROR, message: error.to_string() }.into_response(),
    }
}

/// What pages may tell the log in a minute, so a page in a loop can't fill it.
const CLIENT_EVENTS_A_MINUTE: u32 = 120;

/// How much of a page's error message and stack the log keeps.
const CLIENT_MESSAGE_KEPT: usize = 500;
const CLIENT_STACK_KEPT: usize = 4000;

/// What a page tells of itself (ADR 0173), logged as `silt_web::page`.
async fn client_log(Json(log): Json<crate::protocol::ClientLog>) -> HttpResponse {
    static TOLD: Mutex<Option<(Instant, u32)>> = Mutex::new(None);
    for event in log.events {
        {
            let mut told = TOLD.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let (since, count) = told.get_or_insert((Instant::now(), 0));
            if since.elapsed() >= Duration::from_secs(60) {
                (*since, *count) = (Instant::now(), 0);
            }
            if *count >= CLIENT_EVENTS_A_MINUTE {
                break;
            }
            *count += 1;
        }
        tell_of_page(event);
    }
    StatusCode::NO_CONTENT.into_response()
}

fn tell_of_page(event: crate::protocol::ClientEvent) {
    use crate::protocol::ClientEvent;
    let cut = |text: String, kept: usize| match text.char_indices().nth(kept) {
        Some((at, _)) => format!("{}…", &text[..at]),
        None => text,
    };
    match event {
        ClientEvent::Shown { view, ms, thread } => {
            crate::pulse::requests().took(&format!("view {view}"), Duration::from_millis(ms));
            if ms >= SLOW_REQUEST.as_millis() as u64 {
                tracing::warn!(target: "silt_web::page", view, ms, thread, "a view was slow to show");
            } else if ms >= SLOW_VIEW.as_millis() as u64 {
                tracing::info!(target: "silt_web::page", view, ms, thread, "a view took a while to show");
            } else {
                tracing::debug!(target: "silt_web::page", view, ms, thread, "a view showed");
            }
        }
        ClientEvent::Error { message, source, stack } => {
            let (message, stack) = (cut(message, CLIENT_MESSAGE_KEPT), stack.map(|stack| cut(stack, CLIENT_STACK_KEPT)));
            tracing::warn!(target: "silt_web::page", message, source, stack, "the page met an error it didn't catch");
        }
        ClientEvent::Reconnected { ms } if ms >= SLOW_REQUEST.as_millis() as u64 => {
            tracing::info!(target: "silt_web::page", ms, "the page's event socket connected again");
        }
        ClientEvent::Reconnected { ms } => {
            tracing::debug!(target: "silt_web::page", ms, "the page's event socket connected again")
        }
    }
}

/// A page's view this slow to show is logged, and its request likewise.
const SLOW_VIEW: Duration = Duration::from_millis(500);

/// A page's request this slow is logged: someone waited for it.
const SLOW_REQUEST: Duration = Duration::from_secs(2);

/// Logs a request by its route, never its path or query: those carry ids
/// and, for the event bus, the token.
async fn time_request(request: HttpRequest, next: Next) -> HttpResponse {
    let began = Instant::now();
    let method = request.method().clone();
    let route =
        request.extensions().get::<MatchedPath>().map_or_else(|| "unmatched".to_owned(), |route| route.as_str().to_owned());
    let answering = crate::pulse::requests().open(format!("{method} {route}"));
    let response = next.run(request).await;
    drop(answering);
    let took = began.elapsed();
    let status = response.status().as_u16();
    if took >= SLOW_REQUEST {
        tracing::warn!(%method, route, status, ms = took.as_millis(), "a page's request was slow to answer");
    } else if took >= SLOW_VIEW {
        tracing::info!(%method, route, status, ms = took.as_millis(), "a page's request took a while");
    } else {
        tracing::debug!(%method, route, status, ms = took.as_millis(), "answered a page's request");
    }
    response
}

/// Trades a one-time code from `silt open` for the token.
async fn exchange(State(web): State<Web>, Json(body): Json<Exchange>) -> HttpResponse {
    let fresh = web.codes.lock().expect("lock").remove(&body.code).is_some_and(|made| made.elapsed() < CODE_TTL);
    if fresh {
        Json(json!({ "token": web.token })).into_response()
    } else {
        (StatusCode::UNAUTHORIZED, Json(json!({"error": "this link was used already or is too old; run `silt open` again"})))
            .into_response()
    }
}

/// Refuses requests addressed to any other host, so a web page elsewhere
/// can't reach the API through DNS rebinding.
async fn local_host_only(State(web): State<Web>, request: HttpRequest, next: Next) -> HttpResponse {
    let host = request.headers().get(header::HOST).and_then(|value| value.to_str().ok());
    let allowed = [format!("127.0.0.1:{}", web.port), format!("localhost:{}", web.port)];
    if host.is_some_and(|host| allowed.iter().any(|allowed| allowed == host)) {
        next.run(request).await
    } else {
        (StatusCode::FORBIDDEN, "unexpected host").into_response()
    }
}

async fn authenticate(State(web): State<Web>, request: HttpRequest, next: Next) -> HttpResponse {
    let header_token = request
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "));
    // The browser's WebSocket can't send headers, so the event bus carries
    // the token in the query instead.
    let query_token = request.uri().query().and_then(|query| query.split('&').find_map(|pair| pair.strip_prefix("token=")));
    if header_token.or(query_token).is_some_and(|given| same_token(given, &web.token)) {
        next.run(request).await
    } else {
        (StatusCode::UNAUTHORIZED, Json(json!({"error": "open the UI with `silt open`"}))).into_response()
    }
}

/// Compares without stopping at the first difference, so response timing
/// doesn't reveal how much of a guess was right.
fn same_token(given: &str, expected: &str) -> bool {
    let difference = given.bytes().zip(expected.bytes()).fold(0u8, |difference, (a, b)| difference | (a ^ b));
    given.len() == expected.len() && std::hint::black_box(difference) == 0
}

async fn asset(State(web): State<Web>, request: HttpRequest) -> HttpResponse {
    let path = request.uri().path().trim_start_matches('/');
    let file = match silt_web::Assets::get(path) {
        Some(file) if !path.is_empty() => file,
        _ => match silt_web::Assets::get("index.html") {
            Some(file) => {
                let html = String::from_utf8_lossy(&file.data);
                if web.lan.is_some() {
                    // The page loads before a phone has a session, and its
                    // theme says nothing of the person's work.
                    let html = themed(&Web { lan: None, ..web.clone() }, &html).await;
                    let html =
                        html.replace(r#"name="silt-served-by" content="daemon""#, r#"name="silt-served-by" content="lan""#);
                    return ([(header::CONTENT_TYPE, "text/html; charset=utf-8")], html).into_response();
                }
                return ([(header::CONTENT_TYPE, "text/html; charset=utf-8")], themed(&web, &html).await).into_response();
            }
            None => {
                return (StatusCode::NOT_FOUND, "the web UI was not built; run `pnpm -C web build` and rebuild silt")
                    .into_response();
            }
        },
    };
    let mime = file.metadata.mimetype().to_owned();
    (
        [(header::CONTENT_TYPE, mime), (header::CACHE_CONTROL, silt_web::cache_control(path).to_owned())],
        Body::from(file.data.into_owned()),
    )
        .into_response()
}

/// The page with the picked theme in it (ADR 0098); as built if the themes
/// can't be read.
async fn themed(web: &Web, html: &str) -> String {
    let Ok(theme) = theme_of(web, None, None, None).await else { return html.to_owned() };
    let css = theme["css"].as_str().unwrap_or_default();
    let mode = serde_json::from_value(theme["mode"].clone()).unwrap_or_default();
    let motion = match theme["motion"].as_str() {
        Some("reduced") => Some(crate::theme::MotionAttribute::Reduced),
        Some("full") => Some(crate::theme::MotionAttribute::Full),
        _ => None,
    };
    crate::theme::inject(html, css, mode, motion)
}

/// Sends a request through the daemon's event loop.
/// Every agent's asks of other agents on this machine (ADR 0120).
async fn asks(State(web): State<Web>) -> HttpResponse {
    ask(&web, Request::Asks).await
}

async fn ask_stop(State(web): State<Web>, Path(id): Path<String>) -> HttpResponse {
    ask(&web, Request::AskStop { thread: None, ask: id }).await
}

async fn ask_take(State(web): State<Web>, Path(id): Path<String>) -> HttpResponse {
    ask(&web, Request::AskTake { thread: None, ask: id }).await
}

async fn research_list(State(web): State<Web>) -> HttpResponse {
    ask(&web, Request::ResearchList).await
}

async fn research_start(State(web): State<Web>, Json(input): Json<silt_research::ResearchStartInput>) -> HttpResponse {
    ask(&web, Request::ResearchStart { input }).await
}

#[derive(Deserialize)]
struct ResearchSearchQuery {
    #[serde(default)]
    thread: Option<String>,
    #[serde(default)]
    q: String,
    #[serde(default = "default_research_limit")]
    limit: u32,
}

fn default_research_limit() -> u32 {
    8
}

async fn research_search(State(web): State<Web>, Query(query): Query<ResearchSearchQuery>) -> HttpResponse {
    ask(&web, Request::ResearchSearch { thread: query.thread, query: query.q, limit: query.limit }).await
}

async fn research_approve(
    State(web): State<Web>,
    Path(id): Path<String>,
    input: Option<Json<silt_research::ResearchApproveInput>>,
) -> HttpResponse {
    let input = input.map(|Json(v)| v).unwrap_or_default();
    ask(&web, Request::ResearchApprove { id, input }).await
}

#[derive(Deserialize)]
struct NoteBody {
    note: String,
}

async fn research_revise(State(web): State<Web>, Path(id): Path<String>, Json(body): Json<NoteBody>) -> HttpResponse {
    ask(&web, Request::ResearchRevise { id, note: body.note }).await
}

async fn research_steer(State(web): State<Web>, Path(id): Path<String>, Json(body): Json<NoteBody>) -> HttpResponse {
    ask(&web, Request::ResearchSteer { id, note: body.note }).await
}

async fn research_synthesize(State(web): State<Web>, Path(id): Path<String>) -> HttpResponse {
    ask(&web, Request::ResearchSynthesize { id }).await
}

#[derive(Deserialize)]
struct RetryWorkerBody {
    worker: String,
    #[serde(default)]
    agent: Option<String>,
    #[serde(default)]
    model: Option<String>,
}

async fn research_retry_worker(
    State(web): State<Web>,
    Path(id): Path<String>,
    Json(body): Json<RetryWorkerBody>,
) -> HttpResponse {
    ask(&web, Request::ResearchRetryWorker { id, worker: body.worker, agent: body.agent, model: body.model }).await
}

async fn research_stop(State(web): State<Web>, Path(id): Path<String>) -> HttpResponse {
    ask(&web, Request::ResearchStop { id }).await
}

#[derive(Deserialize, Default)]
struct SaveToRepoBody {
    #[serde(default)]
    path: Option<String>,
}

async fn research_save_to_repo(
    State(web): State<Web>,
    Path(id): Path<String>,
    body: Option<Json<SaveToRepoBody>>,
) -> HttpResponse {
    let path = body.and_then(|Json(b)| b.path);
    ask(&web, Request::ResearchSaveToRepo { id, path }).await
}

async fn ask(web: &Web, request: Request) -> HttpResponse {
    match answer(web, request).await {
        Ok(data) => Json(data).into_response(),
        Err(failed) => failed.into_response(),
    }
}

/// A request the daemon didn't carry out.
struct Failed {
    status: StatusCode,
    message: String,
}

impl IntoResponse for Failed {
    fn into_response(self) -> HttpResponse {
        let refusal = silt_proto::refusal_of(&self.message);
        (self.status, Json(json!({"error": self.message, "refusal": refusal}))).into_response()
    }
}

/// The theme's CSS, mode and motion as `Request::ThemeCss` answers them,
/// read from the themes' files on a thread of its own.
async fn theme_of(
    web: &Web,
    light: Option<String>,
    dark: Option<String>,
    text: Option<silt_theme::TextSettings>,
) -> Result<serde_json::Value, Failed> {
    if let Some(lan) = &web.lan {
        allowed_for_phone(lan, &Request::ThemeCss { light: None, dark: None, text: None })?;
    }
    let themes = Arc::clone(&web.themes);
    tokio::task::spawn_blocking(move || themes.css(light, dark, text))
        .await
        .map_err(|_| Failed { status: StatusCode::SERVICE_UNAVAILABLE, message: "could not read the themes".to_owned() })
}

async fn answer(web: &Web, request: Request) -> Result<serde_json::Value, Failed> {
    if let Some(lan) = &web.lan {
        allowed_for_phone(lan, &request)?;
    }
    let unavailable = |message: &str| Failed { status: StatusCode::SERVICE_UNAVAILABLE, message: message.to_owned() };
    let (reply, answer) = oneshot::channel();
    if !web.doors.send(request, reply) {
        return Err(unavailable("the daemon is stopping"));
    }
    match answer.await {
        Ok(Response::Ok { data }) => Ok(data),
        Ok(Response::Error { message }) => Err(Failed { status: StatusCode::BAD_REQUEST, message }),
        Err(_) => Err(unavailable("the daemon stopped")),
    }
}

/// Refuses a page's call of `capability` unless the person allowed what the
/// artifact's latest version declares of it. The page holding the frame
/// asks them; this stands behind it, for a document the frame navigated to
/// (ADR 0072).
async fn consented(web: &Web, thread: &str, artifact: &str, capability: &str) -> Result<(), Failed> {
    let grants = answer(web, Request::ArtifactGrants { thread: thread.to_owned(), artifact: artifact.to_owned() }).await?;
    if grants.get(capability).and_then(serde_json::Value::as_str) == Some("granted") {
        return Ok(());
    }
    Err(Failed {
        status: StatusCode::FORBIDDEN,
        message: format!("not_granted: the person hasn't allowed this page {capability}"),
    })
}

/// Asks the request `make` builds for this machine's clone of `thread`, as
/// requests the CLI makes from a working directory need one.
async fn ask_in_clone(web: &Web, thread: &str, make: impl FnOnce(PathBuf) -> Request) -> HttpResponse {
    let clone = match answer(web, Request::CloneOf { thread: thread.to_owned() }).await {
        Ok(clone) => clone,
        Err(failed) => return failed.into_response(),
    };
    let Ok(clone) = serde_json::from_value::<PathBuf>(clone) else {
        let message = "unexpected answer from the daemon".to_owned();
        return Failed { status: StatusCode::INTERNAL_SERVER_ERROR, message }.into_response();
    };
    ask(web, make(clone)).await
}

/// The browser's event bus (ADR 0021).
async fn events_socket(State(web): State<Web>, upgrade: WebSocketUpgrade) -> HttpResponse {
    let bus = web.bus.subscribe();
    upgrade.on_upgrade(move |socket| serve_events(socket, bus))
}

async fn rooms_socket(State(web): State<Web>, upgrade: WebSocketUpgrade) -> HttpResponse {
    let caller = crate::lan::CALLER.try_with(Clone::clone).ok();
    upgrade.max_message_size(64 * 1024).on_upgrade(move |socket| as_caller(caller, serve_room(socket, web)))
}

/// Runs `work`, which a socket's upgrade moved to a task of its own, as
/// the phone whose request it was; requests from it are checked as theirs.
async fn as_caller<T>(caller: Option<crate::lan::Caller>, work: impl Future<Output = T>) -> T {
    match caller {
        Some(caller) => crate::lan::CALLER.scope(caller, work).await,
        None => work.await,
    }
}

#[derive(Deserialize)]
struct Join {
    thread: String,
    artifact: String,
    #[serde(default)]
    name: String,
}

/// Hands each delivery to its peer's socket.
fn deliver(web: &Web, deliveries: &serde_json::Value) {
    let peers = web.room_peers.lock().expect("lock");
    for pair in deliveries.as_array().into_iter().flatten() {
        let (Some(peer), Some(heard)) = (pair.get(0).and_then(serde_json::Value::as_str), pair.get(1)) else { continue };
        // A view that stops reading loses what it can't keep up with,
        // rather than growing without end.
        if let Some(sender) = peers.get(peer) {
            let _ = sender.try_send(heard.to_string());
        }
    }
}

/// One view in one room (ADR 0081): it joins with its first message, then
/// what it sends goes through the hub, and what others say comes back.
async fn serve_room(mut socket: WebSocket, web: Web) {
    let Some(Ok(Message::Text(first))) = socket.recv().await else { return };
    let Ok(join) = serde_json::from_str::<Join>(&first) else { return };
    // A thread that syncs with a server has its room there, spanning every
    // machine viewing the page and the hosted app.
    if let Ok(route) = answer(&web, Request::RoomRoute { thread: join.thread.clone() }).await
        && let (Some(url), Some(token)) = (route["url"].as_str(), route["token"].as_str())
    {
        // Every view here shares one socket to the server; one of its own where the server has none.
        match crate::room_mux::join(&web.room_mux, url, token, &first).await {
            Some(channel) => relay_on(socket, channel).await,
            None => relay_room(socket, url, token, first.to_string()).await,
        }
        return;
    }
    let key = silt_proto::rooms::RoomKey { thread: join.thread, artifact: join.artifact, name: join.name };
    let peer = uuid::Uuid::new_v4().simple().to_string();
    let (sender, mut heard) = mpsc::channel(silt_proto::rooms::QUEUED);
    web.room_peers.lock().expect("lock").insert(peer.clone(), sender);
    let mut bus = web.bus.subscribe();
    match answer(&web, Request::RoomJoin { key: key.clone(), peer: peer.clone() }).await {
        Ok(deliveries) => {
            let _ = socket.send(Message::Text(json!({"event": "joined", "peer": peer}).to_string().into())).await;
            deliver(&web, &deliveries);
        }
        Err(failed) => {
            let _ = socket.send(Message::Text(json!({"event": "refused", "reason": failed.message}).to_string().into())).await;
            web.room_peers.lock().expect("lock").remove(&peer);
            return;
        }
    }
    loop {
        tokio::select! {
            message = socket.recv() => match message {
                Some(Ok(Message::Text(text))) => {
                    let Ok(sent) = serde_json::from_str::<silt_proto::rooms::Sent>(&text) else { continue };
                    if let Ok(deliveries) = answer(&web, Request::RoomSend { key: key.clone(), peer: peer.clone(), sent }).await {
                        deliver(&web, &deliveries);
                    }
                }
                Some(Ok(_)) => continue,
                Some(Err(_)) | None => break,
            },
            out = heard.recv() => match out {
                Some(text) => if socket.send(Message::Text(text.into())).await.is_err() { break },
                None => break,
            },
            event = bus.recv() => {
                // What the thread's agent said, for this view if it's addressed here.
                if let Ok(BusEvent::Room { deliveries }) = event {
                    let mine: Vec<&serde_json::Value> = deliveries.as_array().into_iter().flatten().filter(|pair| pair.get(0).and_then(serde_json::Value::as_str) == Some(peer.as_str())).collect();
                    for pair in mine {
                        if let Some(heard) = pair.get(1) && socket.send(Message::Text(heard.to_string().into())).await.is_err() {
                            break;
                        }
                    }
                }
            }
        }
    }
    web.room_peers.lock().expect("lock").remove(&peer);
    if let Ok(deliveries) = answer(&web, Request::RoomLeave { key, peer }).await {
        deliver(&web, &deliveries);
    }
}

/// Relays one view's room on the server's shared socket, both ways until
/// either side closes.
async fn relay_on(mut socket: WebSocket, mut channel: crate::room_mux::Channel) {
    loop {
        tokio::select! {
            message = socket.recv() => match message {
                Some(Ok(Message::Text(text))) => if !channel.send(&text).await { break },
                Some(Ok(_)) => continue,
                Some(Err(_)) | None => break,
            },
            heard = channel.heard.recv() => match heard {
                Some(text) => if socket.send(Message::Text(text.into())).await.is_err() { break },
                None => break,
            },
        }
    }
}

/// Relays one view's room to its server's `/v1/rooms`, as this device,
/// both ways until either side closes.
async fn relay_room(mut socket: WebSocket, server: &str, token: &str, join: String) {
    use futures_util::{SinkExt as _, StreamExt as _};
    use tokio_tungstenite::tungstenite::{self, client::IntoClientRequest as _};
    let refuse = |reason: &str| Message::Text(json!({"event": "refused", "reason": reason}).to_string().into());
    let address = format!("{}/v1/rooms", server.trim_end_matches('/').replacen("http", "ws", 1));
    let Ok(mut request) = address.into_client_request() else {
        let _ = socket.send(refuse("unavailable")).await;
        return;
    };
    let headers = request.headers_mut();
    if let (Ok(auth), Ok(version)) = (format!("Bearer {token}").parse(), silt_proto::PROTOCOL.to_string().parse()) {
        headers.insert("authorization", auth);
        headers.insert(silt_proto::PROTOCOL_HEADER, version);
    }
    let Ok((mut upstream, _)) = tokio_tungstenite::connect_async(request).await else {
        let _ = socket.send(refuse("unavailable: the server can't be reached")).await;
        return;
    };
    if upstream.send(tungstenite::Message::Text(join.into())).await.is_err() {
        return;
    }
    loop {
        tokio::select! {
            message = socket.recv() => match message {
                Some(Ok(Message::Text(text))) => {
                    if upstream.send(tungstenite::Message::Text(text.to_string().into())).await.is_err() { break }
                }
                Some(Ok(_)) => continue,
                Some(Err(_)) | None => break,
            },
            heard = upstream.next() => match heard {
                Some(Ok(tungstenite::Message::Text(text))) => {
                    if socket.send(Message::Text(text.to_string().into())).await.is_err() { break }
                }
                Some(Ok(_)) => continue,
                Some(Err(_)) | None => break,
            },
        }
    }
    let _ = upstream.close(None).await;
}

/// Sends the socket the events of the topics it subscribed to, until it
/// closes.
/// How often an events socket beats, whatever else it says; the page gives
/// a socket up after 25 s of quiet (`QUIET_MS` in `web/src/bus.ts`).
pub(crate) const BEAT: Duration = Duration::from_secs(10);

/// How often at most a socket says the thread listing changed while it keeps
/// changing (#845).
const LISTING_SPACED: Duration = Duration::from_millis(250);

/// When a socket last said `threads`, and whether another waits. A large
/// change's chunks or an import's families announce it many times a second,
/// and each says only that the listing changed, which a page answers by
/// reading the whole listing again: the first goes at once, then one a
/// [`LISTING_SPACED`] at most.
#[derive(Debug, Default)]
struct Spacer {
    sent: Option<tokio::time::Instant>,
    held: bool,
}

impl Spacer {
    /// Whether to send it now; if not, it's sent at [`Spacer::due`].
    fn offer(&mut self, now: tokio::time::Instant) -> bool {
        if self.sent.is_some_and(|sent| now < sent + LISTING_SPACED) {
            self.held = true;
            return false;
        }
        self.sent = Some(now);
        true
    }

    fn due(&self) -> Option<tokio::time::Instant> {
        self.sent.filter(|_| self.held).map(|sent| sent + LISTING_SPACED)
    }

    fn release(&mut self, now: tokio::time::Instant) {
        self.held = false;
        self.sent = Some(now);
    }
}

async fn serve_events(mut socket: WebSocket, mut bus: broadcast::Receiver<BusEvent>) {
    let mut topics: HashSet<String> = HashSet::new();
    let mut beat = tokio::time::interval_at(tokio::time::Instant::now() + BEAT, BEAT);
    beat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut listing = Spacer::default();
    loop {
        let due = listing.due();
        let event = tokio::select! {
            _ = beat.tick() => BusEvent::Beat,
            () = tokio::time::sleep_until(due.unwrap_or_else(tokio::time::Instant::now)), if due.is_some() => {
                listing.release(tokio::time::Instant::now());
                BusEvent::Threads
            }
            message = socket.recv() => match message {
                Some(Ok(Message::Text(text))) => {
                    if let Ok(change) = serde_json::from_str::<BusSubscription>(&text) {
                        topics.extend(change.subscribe);
                        topics.retain(|topic| !change.unsubscribe.contains(topic));
                    }
                    continue;
                }
                Some(Ok(_)) => continue,
                Some(Err(_)) | None => return,
            },
            event = bus.recv() => match event {
                Ok(BusEvent::Threads) if !topics.contains("threads") || !listing.offer(tokio::time::Instant::now()) => continue,
                Ok(event) if event.topic().is_none_or(|topic| topics.contains(&topic)) => event,
                Ok(_) => continue,
                Err(broadcast::error::RecvError::Lagged(_)) => BusEvent::Lagged,
                Err(broadcast::error::RecvError::Closed) => return,
            },
        };
        let Ok(text) = serde_json::to_string(&event) else {
            continue;
        };
        if socket.send(Message::Text(text.into())).await.is_err() {
            return;
        }
    }
}

async fn status(State(web): State<Web>) -> HttpResponse {
    ask(&web, Request::Status).await
}

// Audio never becomes a socket `Request`: streamed audio has no CLI caller
// (ADR 0061). What a take may do is asked of the core, under the rules of
// its workspace (ADR 0168).
async fn dictation_plan(web: &Web, at: VoiceWhere, take: bool) -> Result<DictationPlan, Failed> {
    let plan = answer(web, Request::DictationPlan { thread: at.thread, workspace: at.workspace, take }).await?;
    serde_json::from_value(plan).map_err(|error| Failed { status: StatusCode::INTERNAL_SERVER_ERROR, message: error.to_string() })
}

async fn voice_status(State(web): State<Web>, Query(at): Query<VoiceWhere>) -> HttpResponse {
    match dictation_plan(&web, at, false).await {
        Ok(plan) => Json(web.voice.status(plan)).into_response(),
        Err(failed) => failed.into_response(),
    }
}

async fn voice_model(State(web): State<Web>, Query(at): Query<VoiceWhere>) -> HttpResponse {
    web.voice.start_download();
    voice_status(State(web), Query(at)).await
}

async fn voice_dictate(State(web): State<Web>, Query(at): Query<VoiceWhere>, upgrade: WebSocketUpgrade) -> HttpResponse {
    let plan = match dictation_plan(&web, at, true).await {
        Ok(plan) => plan,
        Err(failed) => return failed.into_response(),
    };
    if let Some(why) = plan.refused_local {
        return Failed { status: StatusCode::FORBIDDEN, message: why }.into_response();
    }
    upgrade.max_message_size(voice::MOST_FRAME_BYTES).on_upgrade(move |socket| voice::dictate(socket, web.voice))
}

/// A take through Scribe: a token that works once, minted with the key that
/// applies where the take is, in the URL the browser opens.
async fn voice_token(State(web): State<Web>, Json(at): Json<VoiceWhere>) -> HttpResponse {
    match scribe_take(&web, at).await {
        Ok(take) => Json(take).into_response(),
        Err(failed) => failed.into_response(),
    }
}

async fn scribe_take(web: &Web, at: VoiceWhere) -> Result<ScribeTake, Failed> {
    let plan = dictation_plan(web, at, true).await?;
    let conflict = |message: &str| Failed { status: StatusCode::CONFLICT, message: message.to_owned() };
    if let Some(why) = plan.refused_elevenlabs {
        return Err(Failed { status: StatusCode::FORBIDDEN, message: why });
    }
    if plan.offline {
        return Err(conflict("offline: dictation through ElevenLabs is off while this machine is offline"));
    }
    let workspace = plan.own_key.then(|| silt_workspace::WorkspaceId::new(&plan.workspace).ok()).flatten();
    let key = tokio::task::spawn_blocking(move || crate::dictation::key(workspace.as_ref())).await.ok().flatten();
    let Some(key) = key else {
        return Err(conflict(if plan.own_key {
            "no key: add one for this workspace in Settings › Workspaces"
        } else {
            "no key: add your ElevenLabs key in Settings › Dictation"
        }));
    };
    let api = crate::scribe::api();
    let token = crate::scribe::mint(&api, &key).await.map_err(minting_failed)?;
    let language = crate::dictation::settings(&crate::paths::data_dir()).language;
    let url = crate::scribe::realtime_url(&api, &token, language.as_deref())
        .map_err(|message| Failed { status: StatusCode::INTERNAL_SERVER_ERROR, message })?;
    Ok(ScribeTake { url })
}

fn minting_failed(error: crate::scribe::MintError) -> Failed {
    let status = match error {
        crate::scribe::MintError::Refused => StatusCode::UNPROCESSABLE_ENTITY,
        crate::scribe::MintError::Unreachable(_) | crate::scribe::MintError::Other { .. } => StatusCode::BAD_GATEWAY,
    };
    Failed { status, message: error.to_string() }
}

async fn local_web_settings(State(web): State<Web>) -> HttpResponse {
    ask(&web, Request::LocalWebSettings).await
}

async fn set_local_web_settings(State(web): State<Web>, Json(settings): Json<crate::protocol::LocalWebSettings>) -> HttpResponse {
    ask(&web, Request::SetLocalWebSettings { settings }).await
}

#[derive(Deserialize)]
struct LocalWebKeyBody {
    provider: crate::protocol::WebSearch,
    /// Forgets the key when unset.
    #[serde(default)]
    key: Option<String>,
}

async fn set_local_web_key(State(web): State<Web>, Json(body): Json<LocalWebKeyBody>) -> HttpResponse {
    ask(&web, Request::SetLocalWebKey { provider: body.provider, key: body.key }).await
}

async fn voice_settings(State(web): State<Web>) -> HttpResponse {
    ask(&web, Request::VoiceSettings).await
}

async fn set_voice_settings(State(web): State<Web>, Json(settings): Json<VoiceSettings>) -> HttpResponse {
    ask(&web, Request::SetVoiceSettings { settings }).await
}

#[derive(Deserialize)]
struct VoiceKeyBody {
    #[serde(default)]
    workspace: Option<String>,
    /// Forgets the key when unset.
    #[serde(default)]
    key: Option<String>,
}

/// Keeps a key once ElevenLabs takes it, or forgets one.
async fn set_voice_key(State(web): State<Web>, Json(body): Json<VoiceKeyBody>) -> HttpResponse {
    let key = body.key.map(|key| key.trim().to_owned()).filter(|key| !key.is_empty());
    let request = Request::SetVoiceKey { workspace: body.workspace, key: key.clone() };
    if let Some(lan) = &web.lan
        && let Err(failed) = allowed_for_phone(lan, &request)
    {
        return failed.into_response();
    }
    if let Some(key) = &key
        && let Err(error) = crate::scribe::mint(&crate::scribe::api(), key).await
    {
        return minting_failed(error).into_response();
    }
    ask(&web, request).await
}

/// The thread listing, sent again only when it may have changed: an
/// unchanged one takes no turn of the core, and one the asker holds is
/// answered `304 Not Modified` (ADR 0189).
async fn threads(State(web): State<Web>, headers: axum::http::HeaderMap) -> HttpResponse {
    if let Some(lan) = &web.lan
        && let Err(failed) = allowed_for_phone(lan, &Request::Threads)
    {
        return failed.into_response();
    }
    let kept = match web.listing.current() {
        Some(kept) => kept,
        None => {
            let version = web.listing.version();
            let data = match answer(&web, Request::Threads).await {
                Ok(data) => data,
                Err(failed) => return failed.into_response(),
            };
            let Ok(body) = serde_json::to_vec(&data) else {
                let message = "could not encode the thread listing".to_owned();
                return Failed { status: StatusCode::INTERNAL_SERVER_ERROR, message }.into_response();
            };
            web.listing.keep(version, body.into())
        }
    };
    listed(&headers, kept.etag, kept.body)
}

/// A listing's answer: `304` when `headers` say the asker holds it.
fn listed(headers: &axum::http::HeaderMap, etag: String, body: axum::body::Bytes) -> HttpResponse {
    let held = headers
        .get(header::IF_NONE_MATCH)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| silt_proto::view::etag_matches(value, &etag));
    // Asked again each time, as it changes without the URL changing.
    let headers = [(header::ETAG, etag), (header::CACHE_CONTROL, "no-cache".to_owned())];
    if held {
        return (StatusCode::NOT_MODIFIED, headers).into_response();
    }
    (headers, [(header::CONTENT_TYPE, "application/json".to_owned())], body).into_response()
}

/// A page of a thread's history; all of it unless asked for less.
#[derive(Deserialize)]
struct HistoryQuery {
    offset: Option<usize>,
    limit: Option<usize>,
    known: Option<usize>,
    /// Entries as they were recorded, with images and long outputs whole.
    #[serde(default)]
    whole: bool,
    tail: Option<usize>,
    before: Option<usize>,
}

async fn history(State(web): State<Web>, Path(thread): Path<String>, Query(page): Query<HistoryQuery>) -> HttpResponse {
    let request = Request::HistoryRead {
        thread,
        offset: page.offset.unwrap_or(0),
        limit: page.limit.unwrap_or(usize::MAX),
        known: page.known,
        cut: !page.whole,
        tail: page.tail,
        before: page.before,
    };
    ask(&web, request).await
}

/// Which recording of an entry its picture is asked of.
#[derive(Deserialize)]
struct ImageQuery {
    time: i64,
}

/// The picture a history entry carried, as the image it is, which a page
/// shows by its URL rather than read into its own memory (#682).
async fn history_image(
    State(web): State<Web>,
    Path((thread, index)): Path<(String, usize)>,
    Query(at): Query<ImageQuery>,
) -> HttpResponse {
    let request = Request::HistoryRead {
        thread: thread.clone(),
        offset: index,
        limit: 1,
        known: None,
        cut: false,
        tail: None,
        before: None,
    };
    let page = match answer(&web, request).await.map(serde_json::from_value::<silt_proto::view::HistoryPage>) {
        Ok(Ok(page)) => page,
        Ok(Err(error)) => {
            return Failed { status: StatusCode::INTERNAL_SERVER_ERROR, message: error.to_string() }.into_response();
        }
        Err(failed) => return failed.into_response(),
    };
    let Some(bytes) =
        page.entries.first().filter(|entry| entry.index == index).and_then(|entry| silt_proto::view::image_bytes(entry, at.time))
    else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let size = bytes.len() as u64;
    silt_media::serve::source(std::io::Cursor::new(bytes), size, &format!("{thread}-{index}-{}", at.time), None, None).await
}

async fn show(State(web): State<Web>, Path(thread): Path<String>) -> HttpResponse {
    ask(&web, Request::Show { thread }).await
}

/// What a thread's page reads as it opens from the agent's side, in one
/// answer (ADR 0195): each part asked for as its own route asks, all at
/// once, and left out if it fails.
async fn opened(State(web): State<Web>, Path(thread): Path<String>) -> HttpResponse {
    let silt_log::Hide { git: hide_git, others: hide_others } = silt_proto::view::GitQuery::default().hide();
    let parts = [
        Request::Live { thread: thread.clone() },
        Request::Turns { thread: thread.clone() },
        Request::Comments { thread: thread.clone(), base: None, hide_git, hide_others, cwd: no_clone() },
        Request::Queue { thread: thread.clone() },
        Request::FilesBehind { thread: thread.clone() },
        Request::ThreadDesignSystem { thread: thread.clone() },
        Request::Approvals { thread: Some(thread), all: false },
    ];
    let [live, turns, comments, queue, behind, design, approvals] = answers(&web, parts).await;
    Json(silt_proto::view::ThreadOpened {
        live,
        turns: turns.and_then(typed),
        comments: comments.and_then(typed),
        queue,
        behind: behind.and_then(typed),
        design,
        approvals,
        ..Default::default()
    })
    .into_response()
}

/// What a thread's page reads as it opens from the files' side, in one
/// answer (ADR 0195), apart from the agent's side's so neither waits on
/// the other.
async fn opened_files(State(web): State<Web>, Path(thread): Path<String>) -> HttpResponse {
    let parts =
        [Request::Unwritten { thread: thread.clone() }, Request::Waiting { thread: thread.clone() }, Request::Handoff { thread }];
    let [unwritten, waiting, handoff] = answers(&web, parts).await;
    Json(silt_proto::view::ThreadOpened {
        unwritten: unwritten.and_then(typed),
        waiting: waiting.and_then(typed),
        handoff: handoff.and_then(typed),
        ..Default::default()
    })
    .into_response()
}

/// Each request's answer, asked for all at once; none for one that failed.
async fn answers<const N: usize>(web: &Web, requests: [Request; N]) -> [Option<serde_json::Value>; N] {
    futures_util::future::join_all(requests.map(|request| answer(web, request)))
        .await
        .into_iter()
        .map(Result::ok)
        .collect::<Vec<_>>()
        .try_into()
        .unwrap_or_else(|_| std::array::from_fn(|_| None))
}

fn typed<T: serde::de::DeserializeOwned>(value: serde_json::Value) -> Option<T> {
    serde_json::from_value(value).ok()
}

async fn turns(State(web): State<Web>, Path(thread): Path<String>) -> HttpResponse {
    ask(&web, Request::Turns { thread }).await
}

async fn unwritten(State(web): State<Web>, Path(thread): Path<String>) -> HttpResponse {
    ask(&web, Request::Unwritten { thread }).await
}

async fn waiting(State(web): State<Web>, Path(thread): Path<String>) -> HttpResponse {
    ask(&web, Request::Waiting { thread }).await
}

async fn files_behind(State(web): State<Web>, Path(thread): Path<String>) -> HttpResponse {
    ask(&web, Request::FilesBehind { thread }).await
}

async fn handoff(State(web): State<Web>, Path(thread): Path<String>) -> HttpResponse {
    ask(&web, Request::Handoff { thread }).await
}

async fn hand_off(State(web): State<Web>, Path(thread): Path<String>) -> HttpResponse {
    ask(&web, Request::HandOff { thread }).await
}

async fn stop_handoff(State(web): State<Web>, Path(thread): Path<String>) -> HttpResponse {
    ask(&web, Request::StopHandoff { thread }).await
}

async fn computer(State(web): State<Web>, Path(thread): Path<String>) -> HttpResponse {
    ask(&web, Request::Computer { thread }).await
}

#[derive(Deserialize)]
struct ComputerControlBody {
    control: crate::protocol::ComputerControl,
}

async fn computer_control(
    State(web): State<Web>,
    Path(thread): Path<String>,
    Json(body): Json<ComputerControlBody>,
) -> HttpResponse {
    ask(&web, Request::ComputerControl { thread, control: body.control }).await
}

#[derive(Deserialize)]
struct HostDesktopQuery {
    thread: Option<String>,
}

async fn host_desktop(State(web): State<Web>, Query(query): Query<HostDesktopQuery>) -> HttpResponse {
    ask(&web, Request::HostDesktop { thread: query.thread }).await
}

#[derive(Deserialize)]
struct HostAnswerBody {
    grant: Vec<crate::protocol::HostGrant>,
}

async fn host_answer(State(web): State<Web>, Path(id): Path<u64>, Json(body): Json<HostAnswerBody>) -> HttpResponse {
    ask(&web, Request::HostAnswer { id, grant: body.grant }).await
}

async fn computer_input(
    State(web): State<Web>,
    Path(thread): Path<String>,
    Json(input): Json<crate::protocol::ComputerInput>,
) -> HttpResponse {
    ask(&web, Request::ComputerInput { thread, input }).await
}

/// The desktop's screen now, as the Computer panel's live view polls it.
async fn computer_frame(State(web): State<Web>, Path(thread): Path<String>) -> HttpResponse {
    use base64::Engine as _;
    match answer(&web, Request::ComputerFrame { thread }).await {
        Ok(data) => match data.as_str().map(|png| base64::engine::general_purpose::STANDARD.decode(png)) {
            Some(Ok(png)) => ([(header::CONTENT_TYPE, "image/png"), (header::CACHE_CONTROL, "no-store")], png).into_response(),
            _ => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
        },
        Err(failed) => failed.into_response(),
    }
}

async fn commits(State(web): State<Web>, Path(thread): Path<String>) -> HttpResponse {
    ask(&web, Request::Commits { thread }).await
}

async fn graph(State(web): State<Web>, Query(query): Query<silt_proto::view::GraphQuery>) -> HttpResponse {
    ask(&web, Request::Graph { query }).await
}

#[derive(Deserialize)]
struct DiffQuery {
    turn: Option<usize>,
    /// With `turn`, the last of a range of turns.
    to_turn: Option<usize>,
    base: Option<String>,
    /// A page of the changed files, as the changes panel shows them.
    offset: Option<usize>,
    limit: Option<usize>,
    /// One file, as a diff too large to read whole is read.
    path: Option<String>,
    /// `hide` leaves out what git itself rewrote (ADR 0069).
    #[serde(default)]
    git: Option<String>,
    /// `hide` leaves out other agents' edits (ADR 0089).
    #[serde(default)]
    others: Option<String>,
    /// Of a diff's stats, only the files whose path holds this.
    #[serde(default)]
    filter: Option<String>,
}

impl DiffQuery {
    fn hide(&self) -> silt_log::Hide {
        silt_proto::view::GitQuery { git: self.git.clone(), others: self.others.clone() }.hide()
    }
}

async fn diff(State(web): State<Web>, Path(thread): Path<String>, Query(query): Query<DiffQuery>) -> HttpResponse {
    let files = query.limit.map(|limit| crate::protocol::FilePage { offset: query.offset.unwrap_or(0), limit });
    let silt_log::Hide { git: hide_git, others: hide_others } = query.hide();
    let base = query.base.filter(|base| !base.is_empty());
    let path = query.path.filter(|path| !path.is_empty());
    ask(&web, Request::Diff { thread, turn: query.turn, to_turn: query.to_turn, base, files, path, hide_git, hide_others }).await
}

async fn diff_stats(State(web): State<Web>, Path(thread): Path<String>, Query(query): Query<DiffQuery>) -> HttpResponse {
    let silt_log::Hide { git: hide_git, others: hide_others } = query.hide();
    let base = query.base.filter(|base| !base.is_empty());
    let page = silt_proto::view::StatsPage { offset: query.offset.unwrap_or(0), limit: query.limit, filter: query.filter };
    ask(&web, Request::DiffStats { thread, turn: query.turn, to_turn: query.to_turn, base, hide_git, hide_others, page }).await
}

async fn thread_seen(State(web): State<Web>, Path(thread): Path<String>, Query(query): Query<DiffQuery>) -> HttpResponse {
    let silt_log::Hide { git: hide_git, others: hide_others } = query.hide();
    let base = query.base.filter(|base| !base.is_empty());
    ask(&web, Request::ThreadSeen { thread, turn: query.turn, to_turn: query.to_turn, base, hide_git, hide_others }).await
}

async fn mark_thread_seen(
    State(web): State<Web>,
    Path(thread): Path<String>,
    Json(mark): Json<silt_proto::view::MarkSeen>,
) -> HttpResponse {
    ask(&web, Request::MarkThreadSeen { thread, mark }).await
}

async fn diff_turns(State(web): State<Web>, Path(thread): Path<String>, Query(query): Query<DiffQuery>) -> HttpResponse {
    let files = query.limit.map(|limit| crate::protocol::FilePage { offset: query.offset.unwrap_or(0), limit });
    let silt_log::Hide { git: hide_git, others: hide_others } = query.hide();
    let base = query.base.filter(|base| !base.is_empty());
    let path = query.path.filter(|path| !path.is_empty());
    ask(&web, Request::DiffTurns { thread, turn: query.turn, to_turn: query.to_turn, base, files, path, hide_git, hide_others })
        .await
}

/// The web UI has no clone of its own; comments that need one say so.
fn no_clone() -> std::path::PathBuf {
    std::path::PathBuf::from("/")
}

#[derive(Deserialize)]
struct CommentsQuery {
    base: Option<String>,
    /// `hide` places them as a diff without git's rewrites shows the lines.
    #[serde(default)]
    git: Option<String>,
    /// `hide`, and without other agents' edits.
    #[serde(default)]
    others: Option<String>,
}

async fn comments(State(web): State<Web>, Path(thread): Path<String>, Query(query): Query<CommentsQuery>) -> HttpResponse {
    let silt_log::Hide { git: hide_git, others: hide_others } =
        silt_proto::view::GitQuery { git: query.git, others: query.others }.hide();
    let base = query.base.filter(|base| !base.is_empty());
    ask(&web, Request::Comments { thread, base, hide_git, hide_others, cwd: no_clone() }).await
}

#[derive(Deserialize)]
struct SentComments {
    comments: Vec<String>,
}

async fn comments_sent(State(web): State<Web>, Path(thread): Path<String>, Json(body): Json<SentComments>) -> HttpResponse {
    ask(&web, Request::CommentsSent { thread, comments: body.comments, cwd: no_clone() }).await
}

#[derive(Deserialize)]
struct NewComment {
    on: CommentOn,
    text: String,
}

async fn add_comment(State(web): State<Web>, Path(thread): Path<String>, Json(body): Json<NewComment>) -> HttpResponse {
    let request = Request::Comment { thread, on: body.on, text: body.text, cwd: no_clone() };
    ask(&web, request).await
}

async fn anchor_lines(
    State(web): State<Web>,
    Path(thread): Path<String>,
    Json(on): Json<silt_proto::view::CommentOn>,
) -> HttpResponse {
    ask(&web, Request::AnchorLines { thread, on, cwd: no_clone() }).await
}

async fn place_anchors(
    State(web): State<Web>,
    Path(thread): Path<String>,
    Json(place): Json<silt_proto::view::PlaceAnchors>,
) -> HttpResponse {
    ask(&web, Request::PlaceAnchors { thread, place, cwd: no_clone() }).await
}

async fn resolve_comment(State(web): State<Web>, Path((thread, comment)): Path<(String, String)>) -> HttpResponse {
    let request = Request::ResolveComment { thread, comment, cwd: no_clone() };
    ask(&web, request).await
}

#[derive(Deserialize)]
struct NewReply {
    text: String,
}

async fn reply(
    State(web): State<Web>,
    Path((thread, comment)): Path<(String, String)>,
    Json(body): Json<NewReply>,
) -> HttpResponse {
    ask(&web, Request::Reply { thread, comment, text: body.text, cwd: no_clone() }).await
}

async fn search(State(web): State<Web>, Query(query): Query<HashMap<String, String>>) -> HttpResponse {
    let text = |name: &str| query.get(name).filter(|value| !value.is_empty()).cloned();
    let number = |name: &str| text(name).and_then(|value| value.parse().ok());
    let request = Request::Search {
        query: text("q").unwrap_or_default(),
        limit: 50,
        filters: SearchFilters {
            repo: text("repo"),
            author: text("author"),
            status: text("status").and_then(|status| status.parse().ok()),
            branch: text("branch"),
            file: text("file"),
            since: number("since"),
            until: number("until"),
            labels: text("labels")
                .map(|raw| raw.split(',').map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned).collect())
                .unwrap_or_default(),
        },
    };
    ask(&web, request).await
}

#[derive(Deserialize)]
struct AfterQuery {
    #[serde(default)]
    after: usize,
}

async fn replica(State(web): State<Web>, Path(thread): Path<String>, Query(query): Query<AfterQuery>) -> HttpResponse {
    ask(&web, Request::Replica { thread, after: query.after }).await
}

#[derive(Deserialize)]
struct BrowserDeltas {
    deltas: String,
}

async fn browser_deltas(State(web): State<Web>, Path(thread): Path<String>, Json(body): Json<BrowserDeltas>) -> HttpResponse {
    ask(&web, Request::BrowserDeltas { thread, deltas: body.deltas }).await
}

async fn git_text(State(web): State<Web>, Path((thread, oid)): Path<(String, String)>) -> HttpResponse {
    ask(&web, Request::GitText { thread, oid }).await
}

async fn artifact_content(State(web): State<Web>, Path((thread, blob)): Path<(String, String)>) -> HttpResponse {
    ask(&web, Request::ArtifactContent { thread, blob }).await
}

#[derive(Debug, Deserialize)]
struct BlobQuery {
    /// One of `silt_media::PREVIEW_EDGES`: the image's preview of that size.
    preview: Option<u32>,
    /// Saved as a file of this name rather than shown.
    download: Option<String>,
}

/// Where the thread's blob is, as Core says, when the thread names it.
async fn blob_source(web: &Web, thread: String, blob: String) -> Result<crate::media::BlobSource, Failed> {
    let data = answer(web, Request::BlobSource { thread, blob }).await?;
    serde_json::from_value(data).map_err(|error| Failed { status: StatusCode::INTERNAL_SERVER_ERROR, message: error.to_string() })
}

/// A blob of the thread's, whole or by range, raw: this machine's copy, or
/// the server's passed on as it comes, so a video plays before it's all
/// here (ADR 0121).
async fn thread_blob(
    State(web): State<Web>,
    Path((thread, blob)): Path<(String, String)>,
    Query(query): Query<BlobQuery>,
    request: HttpRequest,
) -> HttpResponse {
    let source = match blob_source(&web, thread, blob.clone()).await {
        Ok(source) => source,
        Err(failed) => return failed.into_response(),
    };
    let range = request.headers().get(header::RANGE).and_then(|value| value.to_str().ok()).map(str::to_owned);
    if let (Some(blobs), Ok(hash)) = (source.blobs(), blob.parse()) {
        let download = query.download.as_deref();
        match query.preview {
            Some(edge) if silt_media::PREVIEW_EDGES.contains(&edge) => {
                let previews = crate::paths::data_dir().join("previews");
                let Ok(original) = blobs.open(hash) else {
                    return StatusCode::NOT_FOUND.into_response();
                };
                if let Some(preview) = silt_media::serve::preview(original, &previews, &blob, edge).await {
                    return silt_media::serve::file(&preview, &format!("{blob}-{edge}"), range.as_deref(), download).await;
                }
            }
            Some(_) => return (StatusCode::BAD_REQUEST, Json(json!({"error": "a preview is 960 or 2048 px"}))).into_response(),
            None => {}
        }
        let Ok(original) = blobs.open(hash) else {
            return StatusCode::NOT_FOUND.into_response();
        };
        let size = original.len();
        return silt_media::serve::source(original, size, &blob, range.as_deref(), download).await;
    }
    let Some(remote) = source.remote.map(crate::remote::Remote::new) else {
        return (StatusCode::NOT_FOUND, Json(json!({"error": "this file isn't on this machine"}))).into_response();
    };
    let Ok(hash) = blob.parse() else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    match remote.blob_range(hash, range.as_deref()).await {
        Ok(answer) => passed_on(answer, &blob, query.download.as_deref()),
        Err(error) => (StatusCode::NOT_FOUND, Json(json!({"error": error.to_string()}))).into_response(),
    }
}

/// The server's answer for a blob as the browser gets it, with this
/// daemon's own rules for how it's shown.
fn passed_on(answer: reqwest::Response, blob: &str, download: Option<&str>) -> HttpResponse {
    let status = StatusCode::from_u16(answer.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
    let mut builder = HttpResponse::builder().status(status);
    for name in [
        header::CONTENT_TYPE,
        header::CONTENT_LENGTH,
        header::CONTENT_RANGE,
        header::ACCEPT_RANGES,
        header::CONTENT_SECURITY_POLICY,
    ] {
        if let Some(value) =
            answer.headers().get(name.as_str()).and_then(|value| header::HeaderValue::from_bytes(value.as_bytes()).ok())
        {
            builder = builder.header(name, value);
        }
    }
    builder = builder
        .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
        .header(header::CACHE_CONTROL, "private, max-age=31536000, immutable")
        .header(header::ETAG, format!("\"{blob}\""));
    if let Some(name) = download {
        let name: String = name.chars().filter(|char| !char.is_control() && !matches!(char, '"' | '\\' | '/')).collect();
        if let Ok(value) = header::HeaderValue::from_str(&format!("attachment; filename=\"{name}\"")) {
            builder = builder.header(header::CONTENT_DISPOSITION, value);
        }
    }
    builder.body(Body::from_stream(answer.bytes_stream())).unwrap_or_default()
}

/// How much of a blob of the thread's has arrived: whole here, or how much
/// its server has while another machine uploads it (ADR 0121).
async fn thread_blob_state(State(web): State<Web>, Path((thread, blob)): Path<(String, String)>) -> HttpResponse {
    let source = match blob_source(&web, thread, blob.clone()).await {
        Ok(source) => source,
        Err(failed) => return failed.into_response(),
    };
    if let (Some(blobs), Ok(hash)) = (source.blobs(), blob.parse()) {
        let size = blobs.size(hash);
        let state = silt_proto::BlobState {
            stored: true,
            received: size.unwrap_or_default(),
            size,
            refused: source.refused,
            ..Default::default()
        };
        return Json(state).into_response();
    }
    let (Some(remote), Ok(hash)) = (source.remote.map(crate::remote::Remote::new), blob.parse()) else {
        return Json(silt_proto::BlobState::default()).into_response();
    };
    match remote.blob_state(hash).await {
        Ok(state) => Json(state).into_response(),
        Err(error) => (StatusCode::BAD_GATEWAY, Json(json!({"error": error.to_string()}))).into_response(),
    }
}

/// A file a prompt will name, written to disk as it comes, under its hash.
async fn upload(State(web): State<Web>, request: HttpRequest) -> HttpResponse {
    use futures_util::StreamExt;
    use tokio::io::AsyncWriteExt;
    let dir = match answer(&web, Request::MayUpload).await {
        Ok(dir) => PathBuf::from(dir.as_str().unwrap_or_default()),
        Err(failed) => return failed.into_response(),
    };
    let failed = |error: std::io::Error| {
        (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"error": format!("could not keep the file: {error}")}))).into_response()
    };
    if let Err(error) = tokio::fs::create_dir_all(&dir).await {
        return failed(error);
    }
    let temporary = dir.join(format!(".{}.part", uuid::Uuid::new_v4().simple()));
    let written = async {
        let mut file = tokio::fs::File::create(&temporary).await?;
        let mut hasher = blake3::Hasher::new();
        let mut size = 0u64;
        let mut body = request.into_body().into_data_stream();
        while let Some(chunk) = body.next().await {
            let chunk = chunk.map_err(std::io::Error::other)?;
            hasher.update(&chunk);
            size += chunk.len() as u64;
            file.write_all(&chunk).await?;
        }
        file.flush().await?;
        let hash = hasher.finalize().to_hex().to_string();
        tokio::fs::rename(&temporary, dir.join(&hash)).await?;
        Ok::<_, std::io::Error>((hash, size))
    }
    .await;
    match written {
        Ok((upload, size)) => Json(json!({"upload": upload, "size": size})).into_response(),
        Err(error) => {
            let _ = tokio::fs::remove_file(&temporary).await;
            failed(error)
        }
    }
}

async fn themes(State(web): State<Web>) -> HttpResponse {
    ask(&web, Request::Themes).await
}

#[derive(Debug, Deserialize)]
struct ThemeQuery {
    #[serde(default)]
    id: String,
    #[serde(default)]
    light: Option<String>,
    #[serde(default)]
    dark: Option<String>,
    #[serde(default)]
    text: Option<String>,
}

async fn theme_detail(State(web): State<Web>, Query(query): Query<ThemeQuery>) -> HttpResponse {
    ask(&web, Request::ThemeDetail { id: query.id }).await
}

async fn theme_css(State(web): State<Web>, Query(query): Query<ThemeQuery>) -> HttpResponse {
    let text = query.text.as_deref().and_then(|text| serde_json::from_str(text).ok());
    match theme_of(&web, query.light, query.dark, text).await {
        Ok(theme) => Json(theme).into_response(),
        Err(failed) => failed.into_response(),
    }
}

async fn theme_font(State(web): State<Web>, Path((id, file)): Path<(String, String)>) -> HttpResponse {
    use base64::Engine as _;
    let Ok(font) = answer(&web, Request::ThemeFont { id, file }).await else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let media_type = font["media_type"].as_str().unwrap_or("font/woff2").to_owned();
    let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(font["data"].as_str().unwrap_or_default()) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    // Revalidated each time, as a theme's author may be changing it.
    ([(header::CONTENT_TYPE, media_type), (header::CACHE_CONTROL, "no-cache".to_owned())], Body::from(bytes)).into_response()
}

/// A theme file to import: VS Code's are rarely over a few hundred KiB.
const THEME_BODY_BYTES: usize = 4 << 20;

#[derive(Debug, Deserialize)]
struct ThemeImport {
    text: String,
}

async fn import_theme(State(web): State<Web>, Json(body): Json<ThemeImport>) -> HttpResponse {
    ask(&web, Request::ImportTheme { text: body.text }).await
}

#[derive(Debug, Deserialize)]
struct ThemeDuplicate {
    from: String,
}

async fn duplicate_theme(State(web): State<Web>, Json(body): Json<ThemeDuplicate>) -> HttpResponse {
    ask(&web, Request::DuplicateTheme { from: body.from }).await
}

async fn set_appearance(State(web): State<Web>, Json(settings): Json<silt_proto::view::AppearanceSettings>) -> HttpResponse {
    ask(&web, Request::SetAppearance { settings }).await
}

async fn memory_overview(State(web): State<Web>) -> HttpResponse {
    ask(&web, Request::Memory).await
}

#[derive(Deserialize)]
struct MemoryQuery {
    /// The project's clone; without it, what's remembered everywhere.
    #[serde(default)]
    clone: Option<PathBuf>,
}

async fn memory_of(State(web): State<Web>, Query(query): Query<MemoryQuery>) -> HttpResponse {
    ask(&web, Request::MemoryOf { clone: query.clone }).await
}

#[derive(Deserialize)]
struct MemoryChange {
    #[serde(default)]
    clone: Option<PathBuf>,
    store: String,
    #[serde(default)]
    file: Option<String>,
    #[serde(default)]
    text: String,
}

async fn set_memory(State(web): State<Web>, Json(change): Json<MemoryChange>) -> HttpResponse {
    ask(&web, Request::SetMemory { clone: change.clone, store: change.store, file: change.file, text: change.text }).await
}

async fn forget_memory(State(web): State<Web>, Json(change): Json<MemoryChange>) -> HttpResponse {
    let Some(file) = change.file else {
        return Failed { status: StatusCode::BAD_REQUEST, message: "name the memory to forget".into() }.into_response();
    };
    ask(&web, Request::ForgetMemory { clone: change.clone, store: change.store, file }).await
}

#[derive(Deserialize)]
struct MemoryMove {
    #[serde(default)]
    clone: Option<PathBuf>,
    store: String,
    file: String,
    /// The project to move it to; without one, everywhere.
    #[serde(default)]
    to: Option<PathBuf>,
}

#[derive(Deserialize)]
struct CopilotMemoryChange {
    clone: PathBuf,
    on: bool,
}

async fn set_copilot_memory(State(web): State<Web>, Json(change): Json<CopilotMemoryChange>) -> HttpResponse {
    ask(&web, Request::SetCopilotMemory { clone: change.clone, on: change.on }).await
}

async fn send_copilot_memory(State(web): State<Web>) -> HttpResponse {
    ask(&web, Request::SendCopilotMemory).await
}

async fn memory_settings(State(web): State<Web>) -> HttpResponse {
    ask(&web, Request::MemorySettings).await
}

async fn set_memory_settings(State(web): State<Web>, Json(settings): Json<crate::protocol::MemorySettings>) -> HttpResponse {
    ask(&web, Request::SetMemorySettings { settings }).await
}

async fn move_memory(State(web): State<Web>, Json(moved): Json<MemoryMove>) -> HttpResponse {
    ask(&web, Request::MoveMemory { clone: moved.clone, store: moved.store, file: moved.file, to: moved.to }).await
}

async fn network_settings(State(web): State<Web>) -> HttpResponse {
    ask(&web, Request::NetworkSettings).await
}

async fn set_network_settings(State(web): State<Web>, Json(settings): Json<crate::protocol::NetworkSettings>) -> HttpResponse {
    ask(&web, Request::SetNetworkSettings { settings }).await
}

/// The budget asked for in Settings › Storage, in GiB.
#[derive(Deserialize)]
struct StorageBudget {
    blob_budget_gib: f64,
}

async fn storage(State(web): State<Web>) -> HttpResponse {
    ask(&web, Request::Storage).await
}

async fn set_storage(State(web): State<Web>, Json(budget): Json<StorageBudget>) -> HttpResponse {
    ask(&web, Request::SetStorage { blob_budget_gib: budget.blob_budget_gib }).await
}

async fn storage_kept(State(web): State<Web>) -> HttpResponse {
    ask(&web, Request::StorageKept).await
}

async fn evict(State(web): State<Web>) -> HttpResponse {
    ask(&web, Request::Evict).await
}

async fn artifact_settings(State(web): State<Web>) -> HttpResponse {
    ask(&web, Request::ArtifactSettings).await
}

async fn set_artifact_settings(State(web): State<Web>, Json(settings): Json<crate::protocol::ArtifactSettings>) -> HttpResponse {
    ask(&web, Request::SetArtifactSettings { settings }).await
}

#[derive(Deserialize)]
struct FrameAsk {
    #[serde(default)]
    version: Option<u32>,
    #[serde(default)]
    theme: Option<String>,
    /// The origin of the page that will hold the frame.
    #[serde(default)]
    parent: Option<String>,
    /// What the holding page kept for this viewer: their storage, and the
    /// last version's state (ADR 0072).
    #[serde(default)]
    boot: Option<serde_json::Value>,
}

/// A read or write of an artifact's page data, as its page asks through the
/// bridge (ADR 0072).
async fn page_data(
    State(web): State<Web>,
    Path((thread, artifact)): Path<(String, String)>,
    Json(request): Json<silt_proto::page::PageRequest>,
) -> HttpResponse {
    ask(&web, Request::PageData { thread, artifact, asked: request, as_level: None }).await
}

#[derive(Deserialize)]
struct Publish {
    html: String,
    #[serde(default)]
    base: Option<u32>,
}

/// A version a page saves itself as, through the `artifact` capability.
async fn publish_artifact(
    State(web): State<Web>,
    Path((thread, artifact)): Path<(String, String)>,
    Json(publish): Json<Publish>,
) -> HttpResponse {
    ask(&web, Request::PublishArtifact { thread, artifact, html: publish.html, base: publish.base }).await
}

#[derive(Deserialize)]
struct SampleAsk {
    #[serde(default)]
    ask: Option<String>,
    input: serde_json::Value,
    #[serde(default)]
    images: Vec<silt_proto::artifact::SampleImage>,
    #[serde(default)]
    tools: Vec<silt_proto::artifact::SampleTool>,
    #[serde(default)]
    model: silt_proto::artifact::SampleModel,
}

/// A page's question for this machine's agent, its answer streamed on the
/// bus as it comes (ADR 0072).
async fn sample(
    State(web): State<Web>,
    Path((thread, artifact)): Path<(String, String)>,
    Json(asked): Json<SampleAsk>,
) -> HttpResponse {
    if let Err(refused) = consented(&web, &thread, &artifact, "sample").await {
        return refused.into_response();
    }
    let request = Request::Sample {
        thread,
        artifact: Some(artifact),
        ask: asked.ask,
        input: asked.input,
        images: asked.images,
        tools: asked.tools,
        model: asked.model,
    };
    ask(&web, request).await
}

/// One of the files people added to a page, for a view Silt draws itself,
/// such as a whiteboard's images (ADR 0081).
async fn page_asset_content(
    State(web): State<Web>,
    Path((thread, artifact, asset)): Path<(String, String, String)>,
) -> HttpResponse {
    ask(&web, Request::PageAsset { thread, artifact, asset }).await
}

#[derive(Deserialize)]
struct DocPage {
    html: String,
}

/// A doc or a deck printed to a PDF by this machine's headless browser
/// (ADRs 0076, 0077).
async fn artifact_pdf(
    State(web): State<Web>,
    Path((thread, artifact)): Path<(String, String)>,
    Json(page): Json<DocPage>,
) -> HttpResponse {
    ask(&web, Request::ArtifactPdf { thread, artifact, html: page.html }).await
}

#[derive(Deserialize)]
struct SaveVersion {
    #[serde(default)]
    note: Option<String>,
}

/// Keeps a doc, a sheet or a whiteboard as it stands as its next version
/// (ADR 0077).
async fn save_edited_version(
    State(web): State<Web>,
    Path((thread, artifact)): Path<(String, String)>,
    Json(save): Json<SaveVersion>,
) -> HttpResponse {
    ask(&web, Request::SaveEditedVersion { thread, artifact, note: save.note }).await
}

/// A page stops asking its question, which ends its agent's run.
async fn stop_sample(State(web): State<Web>, Path((thread, artifact, ask_name)): Path<(String, String, String)>) -> HttpResponse {
    ask(&web, Request::StopSample { thread, artifact, ask: ask_name }).await
}

/// A page's answer to the agent's call of one of the tools it gave a
/// question (ADR 0072).
async fn sample_tool_result(
    State(web): State<Web>,
    Path((thread, artifact, ask_name, call)): Path<(String, String, String, u32)>,
    Json(result): Json<crate::protocol::SampleToolResult>,
) -> HttpResponse {
    ask(&web, Request::SampleToolResult { thread, artifact, ask: ask_name, call, result }).await
}

/// Adds, lists or deletes the files people added to a page (ADR 0074).
async fn page_assets(
    State(web): State<Web>,
    Path((thread, artifact)): Path<(String, String)>,
    Json(asked): Json<silt_proto::page::AssetRequest>,
) -> HttpResponse {
    ask(&web, Request::PageAssets { thread, artifact, asked }).await
}

/// A page's call of one of the viewer's connectors' tools (ADR 0080).
async fn page_mcp(
    State(web): State<Web>,
    Path((thread, artifact)): Path<(String, String)>,
    Json(asked): Json<crate::mcp_servers::McpAsk>,
) -> HttpResponse {
    if let Err(refused) = consented(&web, &thread, &artifact, "mcp").await {
        return refused.into_response();
    }
    ask(&web, Request::PageMcp { thread, artifact, asked }).await
}

async fn page_connectors(State(web): State<Web>) -> HttpResponse {
    ask(&web, Request::PageConnectors).await
}

async fn set_page_connectors(State(web): State<Web>, Json(connectors): Json<Vec<crate::mcp_servers::McpServer>>) -> HttpResponse {
    ask(&web, Request::SetPageConnectors { connectors }).await
}

async fn import_page_connectors(State(web): State<Web>) -> HttpResponse {
    ask(&web, Request::ImportPageConnectors).await
}

async fn connector_tools(State(web): State<Web>, Path(name): Path<String>) -> HttpResponse {
    ask(&web, Request::ConnectorTools { name }).await
}

#[derive(serde::Deserialize)]
struct ConnectorSecret {
    header: String,
    #[serde(default)]
    value: Option<String>,
}

async fn set_connector_secret(
    State(web): State<Web>,
    Path(name): Path<String>,
    Json(secret): Json<ConnectorSecret>,
) -> HttpResponse {
    ask(&web, Request::SetConnectorSecret { name, header: secret.header, value: secret.value }).await
}

async fn mcp_servers_list(State(web): State<Web>) -> HttpResponse {
    ask(&web, Request::McpServersList).await
}

#[derive(serde::Deserialize)]
struct ProbeBody {
    target: String,
}

async fn mcp_server_probe(State(web): State<Web>, Json(body): Json<ProbeBody>) -> HttpResponse {
    ask(&web, Request::McpServerProbe { target: body.target }).await
}

async fn mcp_server_importable(State(web): State<Web>) -> HttpResponse {
    ask(&web, Request::McpServerImportable).await
}

/// Adds the server, or changes the one at this path's name into it, which
/// may rename it.
async fn mcp_server_put(
    State(web): State<Web>,
    Path(name): Path<String>,
    Json(server): Json<crate::mcp_servers::McpServer>,
) -> HttpResponse {
    ask(&web, Request::McpServerPut { server: Box::new(server), previous: Some(name) }).await
}

async fn mcp_server_remove(State(web): State<Web>, Path(name): Path<String>) -> HttpResponse {
    ask(&web, Request::McpServerRemove { name }).await
}

async fn mcp_server_sign_in(State(web): State<Web>, Path(name): Path<String>) -> HttpResponse {
    ask(&web, Request::McpServerSignIn { name }).await
}

async fn mcp_server_sign_out(State(web): State<Web>, Path(name): Path<String>) -> HttpResponse {
    ask(&web, Request::McpServerSignOut { name }).await
}

#[derive(serde::Deserialize)]
struct ProposalsQuery {
    #[serde(default)]
    thread: Option<String>,
}

async fn mcp_proposals(State(web): State<Web>, Query(query): Query<ProposalsQuery>) -> HttpResponse {
    ask(&web, Request::McpProposals { thread: query.thread }).await
}

#[derive(serde::Deserialize)]
struct ProposalAnswer {
    accept: bool,
}

async fn mcp_proposal_answer(State(web): State<Web>, Path(id): Path<u64>, Json(body): Json<ProposalAnswer>) -> HttpResponse {
    ask(&web, Request::McpProposalAnswer { id, accept: body.accept }).await
}

async fn mcp_servers_missing(State(web): State<Web>, Path(thread): Path<String>) -> HttpResponse {
    ask(&web, Request::McpServersMissing { thread }).await
}

#[derive(serde::Deserialize)]
struct OAuthRedirect {
    state: String,
    #[serde(default)]
    code: Option<String>,
    #[serde(default)]
    error: Option<String>,
}

/// The authorization server sends the browser back here once the person
/// signed in, or didn't; the tab says how it went.
async fn oauth_callback(State(web): State<Web>, Query(redirect): Query<OAuthRedirect>) -> axum::response::Response {
    let asked = Request::McpOAuthCallback { state: redirect.state, code: redirect.code, error: redirect.error };
    let said = match answer(&web, asked).await {
        Ok(data) => data.as_str().unwrap_or("Signed in. You can close this tab.").to_owned(),
        Err(failed) => failed.message,
    };
    axum::response::Html(format!(
        "<!doctype html><meta charset=utf-8><title>Silt</title><body style=\"font-family:system-ui;margin:3rem\"><p>{}</p>",
        html_escape(&said)
    ))
    .into_response()
}

fn html_escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// A doc's text, or edits of it (ADR 0077).
async fn doc_data(
    State(web): State<Web>,
    Path((thread, artifact)): Path<(String, String)>,
    Json(asked): Json<silt_proto::edited::DocRequest>,
) -> HttpResponse {
    ask(&web, Request::DocData { thread, artifact, asked }).await
}

/// A sheet's cells and values, or changes to it (ADR 0077).
async fn sheet_data(
    State(web): State<Web>,
    Path((thread, artifact)): Path<(String, String)>,
    Json(asked): Json<silt_proto::edited::SheetRequest>,
) -> HttpResponse {
    ask(&web, Request::SheetData { thread, artifact, asked }).await
}

/// A sheet as an `.xlsx` workbook, formulas included (ADR 0077).
async fn sheet_xlsx(State(web): State<Web>, Path((thread, artifact)): Path<(String, String)>) -> HttpResponse {
    let mut sheets = Vec::new();
    let (mut sheet, mut count) = (0, 1);
    while sheet < count {
        let asked = silt_proto::edited::SheetRequest::Read { sheet, range: None };
        let request = Request::SheetData { thread: thread.clone(), artifact: artifact.clone(), asked };
        let view = match answer(&web, request).await {
            Ok(view) => view,
            Err(failed) => return failed.into_response(),
        };
        let Ok(view) = serde_json::from_value::<silt_proto::edited::SheetView>(view) else {
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        };
        count = view.sheets;
        let name = view.names.get(usize::from(sheet)).cloned().unwrap_or_else(|| format!("Sheet{}", sheet + 1));
        sheets.push((name, view));
        sheet += 1;
    }
    match silt_proto::edited::xlsx_book(&sheets) {
        Ok(bytes) => xlsx_response(bytes),
        Err(error) => (StatusCode::INTERNAL_SERVER_ERROR, error).into_response(),
    }
}

pub(crate) fn xlsx_response(bytes: Vec<u8>) -> HttpResponse {
    let mut response = (StatusCode::OK, bytes).into_response();
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        header::HeaderValue::from_static("application/vnd.openxmlformats-officedocument.spreadsheetml.sheet"),
    );
    headers.insert(header::CONTENT_DISPOSITION, header::HeaderValue::from_static("attachment; filename=\"sheet.xlsx\""));
    response
}

/// The thread's files, read by a page that declares `files` (ADR 0078).
async fn page_files(
    State(web): State<Web>,
    Path((thread, artifact)): Path<(String, String)>,
    Json(asked): Json<silt_proto::page::FilesRequest>,
) -> HttpResponse {
    if let Err(refused) = consented(&web, &thread, &artifact, "files").await {
        return refused.into_response();
    }
    ask(&web, Request::PageFiles { thread, artifact, asked }).await
}

/// Every artifact in the threads here, for the Artifacts page (ADR 0075).
async fn artifact_listing(State(web): State<Web>) -> HttpResponse {
    ask(&web, Request::ArtifactListing).await
}

async fn artifact_thumbnail(State(web): State<Web>, Path((thread, artifact)): Path<(String, String)>) -> HttpResponse {
    ask(&web, Request::ArtifactThumbnail { thread, artifact }).await
}

#[derive(Deserialize)]
struct Pinned {
    pinned: bool,
}

async fn pin_artifact(
    State(web): State<Web>,
    Path((thread, artifact)): Path<(String, String)>,
    Json(pin): Json<Pinned>,
) -> HttpResponse {
    ask(&web, Request::PinArtifact { thread, artifact, pinned: pin.pinned }).await
}

#[derive(Deserialize)]
struct Archived {
    archived: bool,
}

async fn archive_artifact(
    State(web): State<Web>,
    Path((thread, artifact)): Path<(String, String)>,
    Json(archive): Json<Archived>,
) -> HttpResponse {
    ask(&web, Request::ArchiveArtifact { thread, artifact, archived: archive.archived }).await
}

async fn page_viewer(State(web): State<Web>, Path(thread): Path<String>) -> HttpResponse {
    ask(&web, Request::PageViewer { thread }).await
}

async fn artifact_grants(State(web): State<Web>, Path((thread, artifact)): Path<(String, String)>) -> HttpResponse {
    ask(&web, Request::ArtifactGrants { thread, artifact }).await
}

#[derive(Deserialize)]
struct GrantChange {
    capability: String,
    #[serde(default)]
    state: Option<String>,
    #[serde(default)]
    version: Option<u32>,
}

async fn set_artifact_grant(
    State(web): State<Web>,
    Path((thread, artifact)): Path<(String, String)>,
    Json(change): Json<GrantChange>,
) -> HttpResponse {
    ask(
        &web,
        Request::SetArtifactGrant {
            thread,
            artifact,
            capability: change.capability,
            state: change.state,
            version: change.version,
        },
    )
    .await
}

/// A key that opens one version of an HTML artifact in a frame (ADR 0074).
async fn make_frame(
    State(web): State<Web>,
    Path((thread, artifact)): Path<(String, String)>,
    Json(ask): Json<FrameAsk>,
) -> HttpResponse {
    let request = Request::ArtifactVersion { thread: thread.clone(), id: artifact.clone(), version: ask.version };
    let read = match answer(&web, request).await {
        Ok(read) => read,
        Err(failed) => return failed.into_response(),
    };
    if read["kind"] != "html" {
        return Failed { status: StatusCode::BAD_REQUEST, message: "only an HTML artifact opens in a frame".into() }
            .into_response();
    }
    let grant = crate::frames::FrameGrant {
        thread,
        artifact,
        version: ask.version,
        theme: ask.theme.as_deref().and_then(silt_design::frame::Theme::parse),
        parent: ask.parent.filter(|origin| silt_design::frame::is_origin(origin)),
        boot: crate::frames::boot_of(ask.boot),
    };
    let key = crate::frames::new_key();
    web.frames.lock().expect("lock").insert(key.clone(), grant, "");
    let expires_ms = silt_proto::frames::FRAME_TTL.as_millis() as u64;
    Json(json!({ "path": format!("/f/{key}/"), "expires_in_ms": expires_ms })).into_response()
}

/// The page a frame key opens, composed as every surface composes it, with
/// its policy as a header that also makes its origin opaque.
async fn serve_frame(State(web): State<Web>, Path(key): Path<String>, request: HttpRequest) -> HttpResponse {
    let not_found = || (StatusCode::NOT_FOUND, "this frame's key expired or never existed").into_response();
    // The viewer's storage goes into the page once, and isn't kept with the key after (ADR 0072).
    let Some(grant) = web.frames.lock().expect("lock").open(&key, |grant| grant.boot = None) else {
        return not_found();
    };
    let request_version =
        Request::ArtifactVersion { thread: grant.thread.clone(), id: grant.artifact.clone(), version: grant.version };
    let Ok(read) = answer(&web, request_version).await else {
        return not_found();
    };
    let Ok(read) = serde_json::from_value::<crate::protocol::ArtifactRead>(read) else {
        return not_found();
    };
    use base64::Engine as _;
    let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(&read.data) else {
        return not_found();
    };
    // Offline, a page loads only what Silt kept, never from the CDNs.
    let proxied = crate::network::allowed(&crate::paths::data_dir()).offline
        || answer(&web, Request::ArtifactSettings).await.is_ok_and(|settings| settings["proxy"] == true);
    let host = request.headers().get(header::HOST).and_then(|value| value.to_str().ok()).unwrap_or("127.0.0.1");
    let vendor = proxied.then(|| format!("http://{host}/vendor/"));
    let parts = silt_design::frame::FrameParts {
        style: read.style.as_deref(),
        theme: grant.theme,
        probe: true,
        vendor: vendor.as_deref(),
        parent: grant.parent.as_deref(),
        policy_meta: false,
        boot: grant.boot.as_deref(),
        frozen: None,
    };
    let page = silt_design::frame::compose(&String::from_utf8_lossy(&bytes), &parts);
    let files = format!("http://{host}/f/{key}/");
    framed_response(page, &silt_design::frame::policy_with_files(vendor.as_deref(), &files))
}

/// A file beside a frame's version, or an asset someone added to its page
/// (ADR 0074), fetched by the frame from its own address.
async fn frame_file(State(web): State<Web>, Path((key, path)): Path<(String, String)>) -> HttpResponse {
    let not_found = || (StatusCode::NOT_FOUND, "no such file").into_response();
    let Some(grant) = web.frames.lock().expect("lock").get(&key) else {
        return not_found();
    };
    let request = match path.strip_prefix("_assets/") {
        Some(asset) if silt_proto::page::asset_id_ok(asset) => {
            Request::PageAsset { thread: grant.thread.clone(), artifact: grant.artifact.clone(), asset: asset.to_owned() }
        }
        Some(_) => return not_found(),
        None if silt_proto::artifact::file_path_ok(&path) => {
            Request::ArtifactFile { thread: grant.thread.clone(), id: grant.artifact.clone(), version: grant.version, path }
        }
        None => return not_found(),
    };
    let Ok(answer) = answer(&web, request).await else {
        return not_found();
    };
    let Ok(content) = serde_json::from_value::<silt_proto::view::ArtifactContent>(answer) else {
        return not_found();
    };
    use base64::Engine as _;
    let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(&content.data) else {
        return not_found();
    };
    file_response(bytes, &content.media_type)
}

/// A frame's file: readable by the frame's opaque origin, never sniffed,
/// and run as nothing if opened as a page of its own.
fn file_response(bytes: Vec<u8>, media_type: &str) -> HttpResponse {
    let mut response = (StatusCode::OK, bytes).into_response();
    let headers = response.headers_mut();
    if let Ok(value) = header::HeaderValue::from_str(media_type) {
        headers.insert(header::CONTENT_TYPE, value);
    }
    headers.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, header::HeaderValue::from_static("*"));
    headers.insert(header::X_CONTENT_TYPE_OPTIONS, header::HeaderValue::from_static("nosniff"));
    headers.insert(header::CACHE_CONTROL, header::HeaderValue::from_static("no-store"));
    headers.insert(header::CONTENT_SECURITY_POLICY, header::HeaderValue::from_static(silt_design::frame::FILE_POLICY));
    headers.insert("cross-origin-resource-policy", header::HeaderValue::from_static("cross-origin"));
    response
}

fn framed_response(page: String, policy: &str) -> HttpResponse {
    let mut response = (StatusCode::OK, page).into_response();
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, header::HeaderValue::from_static("text/html; charset=utf-8"));
    if let Ok(value) = header::HeaderValue::from_str(&format!("sandbox allow-scripts; {policy}")) {
        headers.insert(header::CONTENT_SECURITY_POLICY, value);
    }
    headers.insert(header::X_CONTENT_TYPE_OPTIONS, header::HeaderValue::from_static("nosniff"));
    headers.insert(header::CACHE_CONTROL, header::HeaderValue::from_static("no-store"));
    headers.insert(header::REFERRER_POLICY, header::HeaderValue::from_static("no-referrer"));
    headers.insert("cross-origin-resource-policy", header::HeaderValue::from_static("same-site"));
    response
}

/// A CDN file an artifact's frame loads through Silt (ADR 0071).
async fn vendor_file(State(web): State<Web>, Path((host, path)): Path<(String, String)>, request: HttpRequest) -> HttpResponse {
    let query = request.uri().query().map(str::to_owned);
    let reach = crate::network::allowed(&crate::paths::data_dir()).vendor_reach();
    match web.vendor.get(reach, &host, &format!("/{path}"), query.as_deref()).await {
        Ok(fetched) => vendor_response(fetched),
        Err(silt_vendor::VendorError::Refused(why)) => (StatusCode::FORBIDDEN, why).into_response(),
        Err(error) => (StatusCode::BAD_GATEWAY, error.to_string()).into_response(),
    }
}

fn vendor_response(fetched: silt_vendor::Fetched) -> HttpResponse {
    let mut response = (StatusCode::OK, fetched.bytes).into_response();
    let headers = response.headers_mut();
    if let Ok(value) = header::HeaderValue::from_str(&fetched.content_type) {
        headers.insert(header::CONTENT_TYPE, value);
    }
    headers.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, header::HeaderValue::from_static("*"));
    headers.insert(header::CACHE_CONTROL, header::HeaderValue::from_static("public, max-age=31536000, immutable"));
    headers.insert(header::X_CONTENT_TYPE_OPTIONS, header::HeaderValue::from_static("nosniff"));
    headers.insert("cross-origin-resource-policy", header::HeaderValue::from_static("cross-origin"));
    response
}

#[derive(Deserialize, Default)]
struct PresenceBody {
    #[serde(default)]
    file: Option<String>,
    #[serde(default)]
    line: Option<u32>,
    #[serde(default)]
    draft: String,
    #[serde(default)]
    leaving: bool,
}

async fn presence(State(web): State<Web>, Path(thread): Path<String>, Json(body): Json<PresenceBody>) -> HttpResponse {
    let request = Request::Presence { thread, file: body.file, line: body.line, draft: body.draft, leaving: body.leaving };
    ask(&web, request).await
}

/// The thread's live state now; what changes later comes on the event bus.
async fn live(State(web): State<Web>, Path(thread): Path<String>) -> HttpResponse {
    ask(&web, Request::Live { thread }).await
}

async fn agents(State(web): State<Web>) -> HttpResponse {
    ask(&web, Request::AcpAgents).await
}

#[derive(Deserialize)]
struct UsageQuery {
    #[serde(default)]
    thread: Option<String>,
    #[serde(default)]
    refresh: bool,
    #[serde(default)]
    account: Option<String>,
}

async fn agent_usage(State(web): State<Web>, Path(agent): Path<String>, Query(query): Query<UsageQuery>) -> HttpResponse {
    ask(&web, Request::AgentUsage { agent, thread: query.thread, refresh: query.refresh, account: query.account }).await
}

fn default_true() -> bool {
    true
}

fn default_resolution() -> crate::protocol::Resolution {
    crate::protocol::Resolution::Day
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
    resolution: crate::protocol::Resolution,
    #[serde(default)]
    workspace: Option<String>,
    #[serde(default)]
    project: Option<String>,
    #[serde(default)]
    agent: Option<String>,
    #[serde(default = "default_true")]
    include_subagents: bool,
}

async fn usage_overview(State(web): State<Web>, Query(query): Query<UsageOverviewQuery>) -> HttpResponse {
    ask(
        &web,
        Request::UsageOverview {
            since_ms: query.since_ms,
            until_ms: query.until_ms,
            tz_offset_minutes: query.tz_offset_minutes,
            resolution: query.resolution,
            workspace: query.workspace,
            project: query.project,
            agent: query.agent,
            include_subagents: query.include_subagents,
        },
    )
    .await
}

async fn thread_usage(State(web): State<Web>, Path(thread): Path<String>) -> HttpResponse {
    ask(&web, Request::ThreadUsage { thread }).await
}

async fn usage_prices(State(web): State<Web>) -> HttpResponse {
    ask(&web, Request::UsagePrices).await
}

async fn set_usage_prices(State(web): State<Web>, Json(overrides): Json<crate::protocol::PriceOverrides>) -> HttpResponse {
    ask(&web, Request::SetUsagePrices { overrides }).await
}

#[derive(Deserialize)]
struct AgentStart {
    #[serde(default)]
    thread: Option<String>,
    #[serde(default)]
    clone: Option<std::path::PathBuf>,
    agent: String,
    #[serde(default, flatten)]
    options: crate::protocol::StartOptions,
}

#[derive(Deserialize)]
struct Erase {
    #[serde(default)]
    confirm: bool,
}

async fn thread_erase(State(web): State<Web>, Path(thread): Path<String>, Json(body): Json<Erase>) -> HttpResponse {
    ask(&web, Request::ThreadErase { thread, confirm: body.confirm }).await
}

async fn models(State(web): State<Web>) -> HttpResponse {
    ask(&web, Request::Models).await
}

#[derive(Deserialize)]
struct ModelSource {
    source: String,
}

async fn model_pull(State(web): State<Web>, Json(body): Json<ModelSource>) -> HttpResponse {
    ask(&web, Request::ModelPull { source: body.source }).await
}

async fn model_set(State(web): State<Web>, Json(body): Json<crate::protocol::ModelSettings>) -> HttpResponse {
    let crate::protocol::ModelSettings { model, context, kv_cache, sampling, draft } = body;
    ask(&web, Request::ModelSet { model, context, kv_cache, sampling, draft }).await
}

#[derive(Deserialize)]
struct ModelQuery {
    #[serde(default)]
    q: String,
}

async fn model_search(State(web): State<Web>, Query(query): Query<ModelQuery>) -> HttpResponse {
    ask(&web, Request::ModelSearch { query: query.q }).await
}

#[derive(Deserialize)]
struct RepoQuery {
    repo: String,
}

async fn model_files(State(web): State<Web>, Query(query): Query<RepoQuery>) -> HttpResponse {
    ask(&web, Request::ModelFiles { repo: query.repo }).await
}

async fn runtime_pull(State(web): State<Web>) -> HttpResponse {
    ask(&web, Request::RuntimePull).await
}

#[derive(Deserialize)]
struct UpdateQuery {
    /// The commit the desktop app showing the page was built from.
    #[serde(default)]
    desktop: Option<String>,
}

async fn update(State(web): State<Web>, Query(query): Query<UpdateQuery>) -> HttpResponse {
    ask(&web, Request::Update { desktop: query.desktop }).await
}

#[derive(Deserialize)]
struct UpdateBranchBody {
    enabled: bool,
}

#[derive(Deserialize)]
struct UpdateSourceBody {
    repository: String,
    branch: String,
}

async fn update_source(State(web): State<Web>, Json(body): Json<Option<UpdateSourceBody>>) -> HttpResponse {
    ask(&web, Request::SetUpdateSource { target: body.map(|body| (body.repository, body.branch)) }).await
}

async fn update_branch(State(web): State<Web>, Json(body): Json<UpdateBranchBody>) -> HttpResponse {
    ask(&web, Request::SetUpdateBranch { enabled: body.enabled }).await
}

async fn update_check(State(web): State<Web>) -> HttpResponse {
    ask(&web, Request::UpdateCheck).await
}

async fn update_start(State(web): State<Web>) -> HttpResponse {
    ask(&web, Request::UpdateStart).await
}

/// Restart now: stops the daemon, ending its agents' turns, for the update
/// waiting on them to start the new build. Only while one waits, as
/// nothing else would start the daemon again.
async fn update_restart(State(web): State<Web>) -> HttpResponse {
    match answer(&web, Request::UpdateWaiting).await {
        Ok(serde_json::Value::Bool(true)) => ask(&web, Request::Shutdown).await,
        Ok(_) => Failed { status: StatusCode::CONFLICT, message: "no update is waiting to restart the daemon".to_owned() }
            .into_response(),
        Err(failed) => failed.into_response(),
    }
}

async fn daemon_view(State(web): State<Web>) -> HttpResponse {
    ask(&web, Request::DaemonView).await
}

#[derive(Deserialize)]
struct DaemonRestartBody {
    /// Ends the turns of agents working in it rather than waiting for them.
    #[serde(default)]
    now: bool,
}

async fn daemon_restart(State(web): State<Web>, Json(body): Json<DaemonRestartBody>) -> HttpResponse {
    ask(&web, Request::DaemonRestart { now: body.now }).await
}

async fn daemon_restart_cancel(State(web): State<Web>) -> HttpResponse {
    ask(&web, Request::DaemonRestartCancel).await
}

async fn model_remove(State(web): State<Web>, Path(id): Path<String>) -> HttpResponse {
    ask(&web, Request::ModelRemove { model: id }).await
}

async fn chat_settings(State(web): State<Web>) -> HttpResponse {
    ask(&web, Request::ChatSettings).await
}

async fn set_chat_settings(State(web): State<Web>, Json(settings): Json<crate::protocol::ChatSettings>) -> HttpResponse {
    ask(&web, Request::SetChatSettings { settings }).await
}

async fn workspaces(State(web): State<Web>) -> HttpResponse {
    ask(&web, Request::Workspaces).await
}

async fn accounts(State(web): State<Web>) -> HttpResponse {
    ask(&web, Request::Accounts).await
}

async fn set_accounts(State(web): State<Web>, Json(accounts): Json<silt_workspace::Accounts>) -> HttpResponse {
    ask(&web, Request::SetAccounts { accounts }).await
}

#[derive(Deserialize)]
struct AccountKeyBody {
    secret: Option<String>,
}

async fn set_account_key(
    State(web): State<Web>,
    Path((agent, name)): Path<(String, String)>,
    Json(body): Json<AccountKeyBody>,
) -> HttpResponse {
    ask(&web, Request::SetAccountKey { account: format!("{agent}:{name}"), secret: body.secret }).await
}

#[derive(Deserialize)]
struct AccountSignInBody {
    #[serde(default)]
    method: Option<String>,
}

async fn account_sign_in(
    State(web): State<Web>,
    Path((agent, name)): Path<(String, String)>,
    Json(body): Json<AccountSignInBody>,
) -> HttpResponse {
    ask(&web, Request::AccountSignIn { account: format!("{agent}:{name}"), method: body.method }).await
}

#[derive(Deserialize)]
struct AccountCodeBody {
    code: String,
}

async fn account_sign_in_code(
    State(web): State<Web>,
    Path((agent, name)): Path<(String, String)>,
    Json(body): Json<AccountCodeBody>,
) -> HttpResponse {
    ask(&web, Request::AccountSignInCode { account: format!("{agent}:{name}"), code: body.code }).await
}

async fn account_sign_in_cancel(State(web): State<Web>, Path((agent, name)): Path<(String, String)>) -> HttpResponse {
    ask(&web, Request::AccountSignInCancel { account: format!("{agent}:{name}") }).await
}

async fn credentials(State(web): State<Web>) -> HttpResponse {
    ask(&web, Request::Credentials).await
}

#[derive(Deserialize)]
struct DesignSystemsQuery {
    #[serde(default)]
    clone: Option<PathBuf>,
}

async fn design_systems(State(web): State<Web>, Query(query): Query<DesignSystemsQuery>) -> HttpResponse {
    ask(&web, Request::DesignSystems { clone: query.clone }).await
}

async fn design_catalog(State(web): State<Web>) -> HttpResponse {
    ask(&web, Request::DesignCatalog).await
}

#[derive(Deserialize)]
struct DesignSystemQuery {
    source: crate::protocol::DesignSource,
    name: String,
    #[serde(default)]
    clone: Option<PathBuf>,
    #[serde(default)]
    thread: Option<String>,
    #[serde(default)]
    path: Option<String>,
}

async fn design_system(State(web): State<Web>, Query(query): Query<DesignSystemQuery>) -> HttpResponse {
    ask(&web, Request::DesignSystem { source: query.source, name: query.name, clone: query.clone, thread: query.thread }).await
}

async fn design_asset(State(web): State<Web>, Query(query): Query<DesignSystemQuery>) -> HttpResponse {
    let path = query.path.unwrap_or_default();
    ask(&web, Request::DesignAsset { source: query.source, name: query.name, clone: query.clone, thread: query.thread, path })
        .await
}

async fn design_start(State(web): State<Web>, Json(start): Json<crate::protocol::DesignStart>) -> HttpResponse {
    ask(&web, Request::DesignStart(start)).await
}

async fn thread_design(State(web): State<Web>, Path(thread): Path<String>) -> HttpResponse {
    ask(&web, Request::ThreadDesignSystem { thread }).await
}

#[derive(Deserialize)]
struct KeepDesignSystem {
    thread: String,
    name: String,
}

async fn keep_design_system(State(web): State<Web>, Json(body): Json<KeepDesignSystem>) -> HttpResponse {
    ask(&web, Request::KeepDesignSystem { thread: body.thread, name: body.name }).await
}

async fn project_design_systems(State(web): State<Web>) -> HttpResponse {
    ask(&web, Request::ProjectDesignSystems).await
}

#[derive(Deserialize)]
struct ProjectDesignSystem {
    repo: String,
    #[serde(default)]
    design_system: Option<String>,
}

async fn set_project_design_system(State(web): State<Web>, Json(body): Json<ProjectDesignSystem>) -> HttpResponse {
    ask(&web, Request::SetProjectDesignSystem { repo: body.repo, design_system: body.design_system }).await
}

async fn set_workspaces(State(web): State<Web>, Json(workspaces): Json<silt_workspace::Workspaces>) -> HttpResponse {
    ask(&web, Request::SetWorkspaces { workspaces }).await
}

#[derive(Deserialize)]
struct AssignProject {
    repo: String,
    workspace: Option<String>,
}

async fn assign_project(State(web): State<Web>, Json(body): Json<AssignProject>) -> HttpResponse {
    ask(&web, Request::AssignProject { repo: body.repo, workspace: body.workspace }).await
}

async fn make_project(State(web): State<Web>, Path(thread): Path<String>) -> HttpResponse {
    ask(&web, Request::MakeProject { thread }).await
}

async fn agent_start(State(web): State<Web>, Json(body): Json<AgentStart>) -> HttpResponse {
    let request =
        Request::AcpStart { thread: body.thread, clone: body.clone, agent: body.agent, options: Box::new(body.options) };
    ask(&web, request).await
}

#[derive(Deserialize)]
struct CloudStart {
    clone: std::path::PathBuf,
    task: String,
    #[serde(default)]
    agent: Option<String>,
    #[serde(default)]
    environment: Option<String>,
}

async fn cloud_start(State(web): State<Web>, Json(body): Json<CloudStart>) -> HttpResponse {
    ask(&web, Request::CloudStart { clone: body.clone, task: body.task, agent: body.agent, environment: body.environment }).await
}

#[derive(Deserialize)]
struct AntigravityRemoteStart {
    clone: std::path::PathBuf,
    task: String,
    #[serde(default)]
    project: Option<String>,
    #[serde(default)]
    new_project: bool,
}

async fn antigravity_remote_start(State(web): State<Web>, Json(body): Json<AntigravityRemoteStart>) -> HttpResponse {
    let AntigravityRemoteStart { clone, task, project, new_project } = body;
    ask(&web, Request::AntigravityRemoteStart { clone, task, project, new_project }).await
}

async fn cloud_launches(State(web): State<Web>) -> HttpResponse {
    ask(&web, Request::CloudLaunches).await
}

#[derive(Deserialize)]
struct CloudSend {
    text: String,
}

async fn cloud_send(State(web): State<Web>, Path(thread): Path<String>, Json(body): Json<CloudSend>) -> HttpResponse {
    ask(&web, Request::CloudSend { thread, text: body.text }).await
}

async fn cloud_calls(State(web): State<Web>) -> HttpResponse {
    ask(&web, Request::CloudCalls).await
}

#[derive(Deserialize)]
struct CloudAnswer {
    allow: bool,
    #[serde(default)]
    words: Option<String>,
}

async fn cloud_answer(State(web): State<Web>, Path(id): Path<String>, Json(body): Json<CloudAnswer>) -> HttpResponse {
    ask(&web, Request::CloudAnswer { id, allow: body.allow, words: body.words }).await
}

#[derive(Deserialize)]
struct CloneQuery {
    path: std::path::PathBuf,
}

async fn branches(State(web): State<Web>, Query(query): Query<CloneQuery>) -> HttpResponse {
    ask(&web, Request::Branches { clone: query.path }).await
}

async fn thread_state(
    State(web): State<Web>,
    Path(thread): Path<String>,
    Json(change): Json<crate::protocol::StateChange>,
) -> HttpResponse {
    ask(&web, Request::ThreadState { thread, change }).await
}

/// Which server a request that belongs to no thread asks, on a machine
/// signed in to several (ADR 0032); the default when left out.
#[derive(Deserialize, Default)]
struct OnServer {
    #[serde(default)]
    server: Option<String>,
}

impl OnServer {
    fn ask(self, request: Request) -> Request {
        match self.server {
            Some(server) => Request::OnServer { server, asking: Box::new(request) },
            None => request,
        }
    }
}

async fn org(State(web): State<Web>, Query(on): Query<OnServer>) -> HttpResponse {
    ask(&web, on.ask(Request::Org)).await
}

async fn org_change(
    State(web): State<Web>,
    Query(on): Query<OnServer>,
    Json(change): Json<silt_proto::OrgChange>,
) -> HttpResponse {
    ask(&web, on.ask(Request::OrgChange { change })).await
}

#[derive(Deserialize)]
struct LeaveOrg {
    server: String,
}

#[derive(Deserialize)]
struct PublishVersion {
    #[serde(default)]
    version: Option<u32>,
}

async fn publish_to_server(
    State(web): State<Web>,
    Path((id, artifact)): Path<(String, String)>,
    Json(publish): Json<PublishVersion>,
) -> HttpResponse {
    ask(&web, Request::PublishToServer { thread: id, artifact, version: publish.version }).await
}

async fn leave_org(State(web): State<Web>, Json(leave): Json<LeaveOrg>) -> HttpResponse {
    ask(&web, Request::LeaveOrg { server: Some(leave.server) }).await
}

async fn people(State(web): State<Web>, Query(on): Query<OnServer>) -> HttpResponse {
    ask(&web, on.ask(Request::People)).await
}

async fn people_change(
    State(web): State<Web>,
    Query(on): Query<OnServer>,
    Json(change): Json<silt_proto::PeopleChange>,
) -> HttpResponse {
    ask(&web, on.ask(Request::PeopleChange { change })).await
}

async fn sync_lowering(
    State(web): State<Web>,
    Query(on): Query<OnServer>,
    Json(sync): Json<silt_proto::OrgSync>,
) -> HttpResponse {
    ask(&web, on.ask(Request::SyncLowering { sync })).await
}

async fn projects(State(web): State<Web>, Query(on): Query<OnServer>) -> HttpResponse {
    ask(&web, on.ask(Request::Projects)).await
}

async fn notification_settings(State(web): State<Web>, Query(on): Query<OnServer>) -> HttpResponse {
    ask(&web, on.ask(Request::NotificationSettings)).await
}

async fn notification_setting(
    State(web): State<Web>,
    Query(on): Query<OnServer>,
    Json(setting): Json<silt_proto::KindSetting>,
) -> HttpResponse {
    ask(&web, on.ask(Request::NotificationSetting { setting })).await
}

async fn thread_links(State(web): State<Web>, Path(thread): Path<String>) -> HttpResponse {
    ask(&web, Request::ThreadLinks { thread }).await
}

async fn thread_link(
    State(web): State<Web>,
    Path(thread): Path<String>,
    Json(link): Json<crate::protocol::NewLink>,
) -> HttpResponse {
    ask(&web, Request::ThreadLink { thread, link }).await
}

async fn thread_link_revoke(State(web): State<Web>, Path((thread, link)): Path<(String, i64)>) -> HttpResponse {
    ask(&web, Request::ThreadLinkRevoke { thread, link }).await
}

async fn pair_phone(State(web): State<Web>, Query(on): Query<OnServer>) -> HttpResponse {
    ask(&web, on.ask(Request::PairPhone)).await
}

async fn devices(State(web): State<Web>, Query(on): Query<OnServer>) -> HttpResponse {
    ask(&web, on.ask(Request::Devices)).await
}

async fn device_change(
    State(web): State<Web>,
    Path(id): Path<String>,
    Query(on): Query<OnServer>,
    Json(change): Json<crate::protocol::DeviceChange>,
) -> HttpResponse {
    ask(&web, on.ask(Request::DeviceChange { id, change })).await
}

async fn device_revoke(State(web): State<Web>, Path(id): Path<String>, Query(on): Query<OnServer>) -> HttpResponse {
    ask(&web, on.ask(Request::DeviceRevoke { id })).await
}

async fn add_clone(State(web): State<Web>, Json(body): Json<CloneQuery>) -> HttpResponse {
    ask(&web, Request::AddClone { path: body.path }).await
}

async fn new_project(State(web): State<Web>, Json(body): Json<CloneQuery>) -> HttpResponse {
    ask(&web, Request::NewProject { path: body.path }).await
}

/// A multi-repo project to make (ADR 0225).
#[derive(serde::Deserialize)]
struct MakeMulti {
    name: String,
    folder: PathBuf,
    members: Vec<silt_proto::project::Member>,
}

async fn make_multi_project(State(web): State<Web>, Json(body): Json<MakeMulti>) -> HttpResponse {
    ask(&web, Request::MakeMultiProject { name: body.name, folder: body.folder, members: body.members }).await
}

async fn set_multi_members(State(web): State<Web>, Json(body): Json<silt_proto::project::SetMembers>) -> HttpResponse {
    ask(&web, Request::SetMultiMembers(body)).await
}

/// Where a multi-repo project made elsewhere goes on this machine.
#[derive(serde::Deserialize)]
struct MultiFolder {
    repo: String,
    folder: PathBuf,
}

async fn set_multi_folder(State(web): State<Web>, Json(body): Json<MultiFolder>) -> HttpResponse {
    ask(&web, Request::SetMultiFolder { repo: body.repo, folder: body.folder }).await
}

async fn found_folders(State(web): State<Web>) -> HttpResponse {
    ask(&web, Request::FoundFolders).await
}

#[derive(Deserialize)]
struct FolderQuery {
    dir: PathBuf,
}

async fn subfolders(State(web): State<Web>, Query(query): Query<FolderQuery>) -> HttpResponse {
    ask(&web, Request::Subfolders { dir: query.dir }).await
}

#[derive(Deserialize)]
struct ImportFound {
    #[serde(default)]
    paths: Vec<PathBuf>,
}

async fn import_found(State(web): State<Web>, Json(body): Json<ImportFound>) -> HttpResponse {
    ask(&web, Request::ImportFound { paths: body.paths }).await
}

#[derive(Deserialize)]
struct CloneProject {
    url: String,
    path: PathBuf,
}

async fn clone_project(State(web): State<Web>, Json(body): Json<CloneProject>) -> HttpResponse {
    ask(&web, Request::CloneProject { url: body.url, path: body.path }).await
}

#[derive(Deserialize)]
struct ProjectHome {
    repo: String,
    home: String,
}

#[derive(Deserialize)]
struct RecordLimitQuery {
    #[serde(default)]
    repo: Option<String>,
}

async fn record_limit(State(web): State<Web>, Query(query): Query<RecordLimitQuery>) -> HttpResponse {
    ask(&web, Request::RecordLimit { repo: query.repo }).await
}

async fn set_record_limit(State(web): State<Web>, Json(body): Json<silt_proto::view::SetRecordLimit>) -> HttpResponse {
    ask(&web, Request::SetRecordLimit(body)).await
}

async fn large_scans(State(web): State<Web>) -> HttpResponse {
    ask(&web, Request::LargeScans).await
}

#[derive(Deserialize)]
struct IgnoreLargeScan {
    thread: String,
    dir: String,
    place: crate::protocol::IgnorePlace,
}

async fn ignore_large_scan(State(web): State<Web>, Json(body): Json<IgnoreLargeScan>) -> HttpResponse {
    ask(&web, Request::IgnoreLargeScan { thread: body.thread, dir: body.dir, place: body.place }).await
}

#[derive(Deserialize)]
struct DismissLargeScan {
    repo: String,
    #[serde(default)]
    dir: Option<String>,
}

async fn dismiss_large_scan(State(web): State<Web>, Json(body): Json<DismissLargeScan>) -> HttpResponse {
    ask(&web, Request::DismissLargeScan { repo: body.repo, dir: body.dir }).await
}

#[derive(Deserialize)]
struct WarnAgain {
    repo: String,
    dir: String,
}

async fn warn_again(State(web): State<Web>, Json(body): Json<WarnAgain>) -> HttpResponse {
    ask(&web, Request::WarnAgain { repo: body.repo, dir: body.dir }).await
}

async fn project_home(State(web): State<Web>, Json(body): Json<ProjectHome>) -> HttpResponse {
    ask(&web, Request::ProjectHome { repo: body.repo, home: body.home }).await
}

#[derive(Deserialize)]
struct AgentPrompt {
    text: String,
    #[serde(default)]
    plan: bool,
    #[serde(default)]
    attachments: Vec<crate::protocol::PromptAttachment>,
}

/// A prompt's body: its files, in base64, as large as `acp::decode` takes.
const PROMPT_BODY_BYTES: usize = 36 << 20;

async fn agent_prompt(State(web): State<Web>, Path(thread): Path<String>, Json(body): Json<AgentPrompt>) -> HttpResponse {
    ask(&web, Request::AcpPrompt { thread, text: body.text, plan: body.plan, attachments: body.attachments }).await
}

async fn agent_cancel(State(web): State<Web>, Path(thread): Path<String>) -> HttpResponse {
    ask(&web, Request::AcpCancel { thread }).await
}

async fn agent_interrupt(State(web): State<Web>, Path(thread): Path<String>) -> HttpResponse {
    ask(&web, Request::AcpInterrupt { thread }).await
}

async fn agent_stop_task(State(web): State<Web>, Path((thread, call)): Path<(String, String)>) -> HttpResponse {
    ask(&web, Request::AcpStopTask { thread, call }).await
}

#[derive(Deserialize)]
struct AgentAnswer {
    id: u64,
    #[serde(default)]
    option: Option<String>,
}

async fn agent_answer(State(web): State<Web>, Path(thread): Path<String>, Json(body): Json<AgentAnswer>) -> HttpResponse {
    let request = Request::AcpAnswer { thread, id: body.id, option: body.option };
    ask(&web, request).await
}

#[derive(Deserialize)]
struct EscalationAnswer {
    id: u64,
    allow: bool,
    #[serde(default)]
    words: Option<String>,
}

/// The person's answer to a call Auto refused that the agent asks them to
/// allow (ADR 0132).
async fn agent_escalation(
    State(web): State<Web>,
    Path(thread): Path<String>,
    Json(body): Json<EscalationAnswer>,
) -> HttpResponse {
    ask(&web, Request::EscalationAnswer { thread, id: body.id, allow: body.allow, words: body.words }).await
}

#[derive(Deserialize)]
struct JudgeChoice {
    #[serde(default)]
    judge: Option<silt_workspace::Judge>,
}

/// Who checks the thread's commands on Auto; the workspace's default when
/// none (ADR 0132).
async fn agent_judge(State(web): State<Web>, Path(thread): Path<String>, Json(body): Json<JudgeChoice>) -> HttpResponse {
    ask(&web, Request::SetJudge { thread, judge: body.judge }).await
}

#[derive(Deserialize)]
struct AgentReply {
    id: u64,
    /// Each field's chosen values; none declines the question.
    #[serde(default)]
    answers: Option<std::collections::BTreeMap<String, Vec<String>>>,
}

async fn agent_reply(State(web): State<Web>, Path(thread): Path<String>, Json(body): Json<AgentReply>) -> HttpResponse {
    let answers = body.answers.map(|answers| answers.into_iter().collect());
    ask(&web, Request::AcpReply { thread, id: body.id, answers }).await
}

#[derive(Deserialize)]
struct AgentSignIn {
    method: String,
}

async fn copilot_sign_in(
    State(web): State<Web>,
    Path(thread): Path<String>,
    Json(choice): Json<crate::protocol::CopilotSignIn>,
) -> HttpResponse {
    ask(&web, Request::CopilotSignIn { thread, choice }).await
}

async fn agent_sign_in(State(web): State<Web>, Path(thread): Path<String>, Json(body): Json<AgentSignIn>) -> HttpResponse {
    ask(&web, Request::AcpSignIn { thread, method: body.method }).await
}

#[derive(Deserialize)]
struct AgentSignInCode {
    code: String,
}

async fn agent_sign_in_code(
    State(web): State<Web>,
    Path(thread): Path<String>,
    Json(body): Json<AgentSignInCode>,
) -> HttpResponse {
    ask(&web, Request::AcpSignInCode { thread, code: body.code }).await
}

async fn agent_sign_in_cancel(State(web): State<Web>, Path(thread): Path<String>) -> HttpResponse {
    ask(&web, Request::AcpSignInCancel { thread }).await
}

async fn agent_steer(State(web): State<Web>, Path(thread): Path<String>, Json(body): Json<AgentPrompt>) -> HttpResponse {
    ask(&web, Request::AcpSteer { thread, text: body.text, attachments: body.attachments }).await
}

#[derive(Deserialize)]
struct PresetBody {
    preset: crate::protocol::Preset,
}

async fn agent_preset(State(web): State<Web>, Path(thread): Path<String>, Json(body): Json<PresetBody>) -> HttpResponse {
    ask(&web, Request::AgentPreset { thread, preset: body.preset }).await
}

#[derive(Deserialize)]
struct SandboxBody {
    sandbox: Option<silt_workspace::SandboxChoice>,
}

async fn agent_sandbox(State(web): State<Web>, Path(thread): Path<String>, Json(body): Json<SandboxBody>) -> HttpResponse {
    ask(&web, Request::AgentSandbox { thread, sandbox: body.sandbox }).await
}

#[derive(Deserialize)]
struct ComputerBody {
    added: bool,
}

async fn agent_computer(State(web): State<Web>, Path(thread): Path<String>, Json(body): Json<ComputerBody>) -> HttpResponse {
    ask(&web, Request::AgentComputer { thread, added: body.added }).await
}

#[derive(Deserialize)]
struct ModeBody {
    mode: String,
}

async fn agent_mode(State(web): State<Web>, Path(thread): Path<String>, Json(body): Json<ModeBody>) -> HttpResponse {
    ask(&web, Request::AcpMode { thread, mode: body.mode }).await
}

#[derive(Deserialize)]
struct SettingBody {
    id: String,
    value: String,
}

async fn agent_setting(State(web): State<Web>, Path(thread): Path<String>, Json(body): Json<SettingBody>) -> HttpResponse {
    ask(&web, Request::AcpSetting { thread, id: body.id, value: body.value }).await
}

async fn queue(State(web): State<Web>, Path(thread): Path<String>) -> HttpResponse {
    ask(&web, Request::Queue { thread }).await
}

async fn queue_add(State(web): State<Web>, Path(thread): Path<String>, Json(body): Json<AgentPrompt>) -> HttpResponse {
    ask(&web, Request::QueueAdd { thread, text: body.text }).await
}

async fn queue_edit(
    State(web): State<Web>,
    Path((thread, id)): Path<(String, i64)>,
    Json(body): Json<AgentPrompt>,
) -> HttpResponse {
    ask(&web, Request::QueueEdit { thread, id, text: body.text }).await
}

async fn queue_remove(State(web): State<Web>, Path((thread, id)): Path<(String, i64)>) -> HttpResponse {
    ask(&web, Request::QueueRemove { thread, id }).await
}

#[derive(Deserialize)]
struct QueueMove {
    to: usize,
}

async fn queue_move(
    State(web): State<Web>,
    Path((thread, id)): Path<(String, i64)>,
    Json(body): Json<QueueMove>,
) -> HttpResponse {
    ask(&web, Request::QueueMove { thread, id, to: body.to }).await
}

async fn queue_send(State(web): State<Web>, Path((thread, id)): Path<(String, i64)>) -> HttpResponse {
    ask(&web, Request::QueueSend { thread, id }).await
}

async fn agent_stop(State(web): State<Web>, Path(thread): Path<String>) -> HttpResponse {
    ask(&web, Request::AcpStop { thread }).await
}

#[derive(Deserialize)]
struct InboxQuery {
    #[serde(default)]
    all: bool,
}

async fn inbox(State(web): State<Web>, Query(query): Query<InboxQuery>, Query(on): Query<OnServer>) -> HttpResponse {
    ask(&web, on.ask(Request::Inbox { all: query.all })).await
}

async fn inbox_read(State(web): State<Web>, Query(on): Query<OnServer>, Json(read): Json<silt_proto::InboxRead>) -> HttpResponse {
    ask(&web, on.ask(Request::InboxRead { read })).await
}

#[derive(Deserialize)]
struct ApprovalsQuery {
    thread: Option<String>,
    #[serde(default)]
    all: bool,
}

async fn approvals(State(web): State<Web>, Query(query): Query<ApprovalsQuery>) -> HttpResponse {
    ask(&web, Request::Approvals { thread: query.thread, all: query.all }).await
}

#[derive(Deserialize)]
struct ApprovalBody {
    approve: bool,
    hash: String,
    #[serde(default)]
    grant: Option<crate::plugins::GrantScope>,
}

async fn approval_answer(State(web): State<Web>, Path(id): Path<u64>, Json(body): Json<ApprovalBody>) -> HttpResponse {
    ask(&web, Request::ApprovalAnswer { id, approve: body.approve, hash: body.hash, grant: body.grant }).await
}

async fn grant_revoke(State(web): State<Web>, Path(id): Path<u64>) -> HttpResponse {
    ask(&web, Request::GrantRevoke { id }).await
}

#[derive(Deserialize)]
struct FolderBody {
    path: String,
}

async fn folder_revoke(State(web): State<Web>, Path(thread): Path<String>, Json(body): Json<FolderBody>) -> HttpResponse {
    ask(&web, Request::FolderRevoke { thread, path: body.path }).await
}

#[derive(Deserialize)]
struct ReleaseBody {
    device: String,
}

async fn release_device(State(web): State<Web>, Path(thread): Path<String>, Json(body): Json<ReleaseBody>) -> HttpResponse {
    ask(&web, Request::ReleaseDevice { thread, device: body.device }).await
}

async fn access(State(web): State<Web>, Path(thread): Path<String>) -> HttpResponse {
    ask(&web, Request::Access { thread }).await
}

async fn plugins(State(web): State<Web>) -> HttpResponse {
    ask(&web, Request::Plugins).await
}

#[derive(Deserialize)]
struct PluginTurnBody {
    on: bool,
}

async fn plugin_turn(
    State(web): State<Web>,
    Path((id, workspace)): Path<(String, String)>,
    Json(body): Json<PluginTurnBody>,
) -> HttpResponse {
    ask(&web, Request::PluginTurn { id, workspace, on: body.on }).await
}

#[derive(Deserialize)]
struct PluginRuleBody {
    action: String,
    rule: Option<silt_plugin::Rule>,
    #[serde(default)]
    field: Option<String>,
    #[serde(default)]
    pattern: Option<String>,
    #[serde(default)]
    environment: Option<String>,
}

async fn plugin_rule(State(web): State<Web>, Path(id): Path<String>, Json(body): Json<PluginRuleBody>) -> HttpResponse {
    let PluginRuleBody { action, rule, field, pattern, environment } = body;
    ask(&web, Request::PluginRule { id, action, rule, field, pattern, environment }).await
}

#[derive(Deserialize)]
struct PluginSetBody {
    key: String,
    value: serde_json::Value,
    #[serde(default)]
    environment: Option<String>,
    #[serde(default)]
    workspace: Option<String>,
}

async fn plugin_set(State(web): State<Web>, Path(id): Path<String>, Json(body): Json<PluginSetBody>) -> HttpResponse {
    ask(
        &web,
        Request::PluginSet { id, key: body.key, value: body.value, environment: body.environment, workspace: body.workspace },
    )
    .await
}

#[derive(Deserialize)]
struct PluginEnvironmentBody {
    patterns: Vec<String>,
}

async fn plugin_environment(
    State(web): State<Web>,
    Path((id, name)): Path<(String, String)>,
    Json(body): Json<PluginEnvironmentBody>,
) -> HttpResponse {
    ask(&web, Request::PluginEnvironment { id, name, patterns: body.patterns }).await
}

#[derive(Deserialize)]
struct PluginTrustBody {
    trusted: bool,
}

async fn plugin_activity(State(web): State<Web>, Path(id): Path<String>) -> HttpResponse {
    ask(&web, Request::PluginActivity { id }).await
}

async fn plugin_trust(State(web): State<Web>, Path(publisher): Path<String>, Json(body): Json<PluginTrustBody>) -> HttpResponse {
    ask(&web, Request::PluginTrust { publisher, trusted: body.trusted }).await
}

#[derive(Deserialize)]
struct PluginSourceBody {
    url: String,
    /// The commit the person was shown, for an add.
    #[serde(default)]
    commit: String,
    #[serde(default)]
    workspaces: Vec<String>,
}

/// What a plugin from git gets, read here, off the core: cloning takes a while.
async fn plugin_preview(Json(body): Json<PluginSourceBody>) -> HttpResponse {
    match crate::plugins::install::preview(&crate::paths::data_dir(), &body.url).await {
        Ok(preview) => Json(preview).into_response(),
        Err(error) => Failed { status: StatusCode::BAD_REQUEST, message: error.to_string() }.into_response(),
    }
}

/// Adds a plugin from git, built here, off the core: building takes a while.
async fn plugin_add(State(web): State<Web>, Json(body): Json<PluginSourceBody>) -> HttpResponse {
    match crate::plugins::install::add_from_git(&crate::paths::data_dir(), &body.url, &body.commit, &body.workspaces).await {
        Ok(installed) => {
            let _ = web.bus.send(BusEvent::Approvals);
            Json(installed).into_response()
        }
        Err(error) => Failed { status: StatusCode::BAD_REQUEST, message: error.to_string() }.into_response(),
    }
}

/// Looks for updates of the plugins added from git, off the core: it asks
/// each repository.
async fn plugin_check() -> HttpResponse {
    match tokio::task::spawn_blocking(|| crate::plugins::updates::check(&crate::paths::data_dir())).await {
        Ok(updates) => Json(updates).into_response(),
        Err(error) => Failed { status: StatusCode::INTERNAL_SERVER_ERROR, message: error.to_string() }.into_response(),
    }
}

#[derive(Deserialize)]
struct PluginUpdateBody {
    /// The person agreed to what the update adds.
    #[serde(default)]
    consented: bool,
}

/// Updates a plugin added from git to the version waiting, built here, off
/// the core.
async fn plugin_update(State(web): State<Web>, Path(id): Path<String>, Json(body): Json<PluginUpdateBody>) -> HttpResponse {
    match crate::plugins::updates::apply(&crate::paths::data_dir(), &id, body.consented).await {
        Ok(installed) => {
            let _ = web.bus.send(BusEvent::Approvals);
            Json(installed).into_response()
        }
        Err(error) => Failed { status: StatusCode::BAD_REQUEST, message: error.to_string() }.into_response(),
    }
}

async fn plugin_remove(State(web): State<Web>, Path(name): Path<String>) -> HttpResponse {
    ask(&web, Request::PluginRemove { name }).await
}

async fn merge_requests(State(web): State<Web>) -> HttpResponse {
    ask(&web, Request::MrList { thread: None }).await
}

async fn merge_request(
    State(web): State<Web>,
    Path(mr): Path<String>,
    Query(query): Query<silt_proto::view::GitQuery>,
    Query(brief): Query<silt_proto::view::MrQuery>,
) -> HttpResponse {
    let silt_log::Hide { git: hide_git, others: hide_others } = query.hide();
    match mr_shown(&web, mr, hide_git, hide_others).await {
        Ok((mut details, _)) => {
            if brief.brief {
                silt_proto::view::brief_mr(&mut details);
            }
            Json(details).into_response()
        }
        Err(failed) => failed.into_response(),
    }
}

/// A merge request's details, its diff left out when too large to read
/// whole, and that diff cut into its files, kept for the pages asked for
/// after (ADR 0193).
async fn mr_shown(
    web: &Web,
    mr: String,
    hide_git: bool,
    hide_others: bool,
) -> Result<(serde_json::Value, Arc<silt_proto::view::SplitDiff>), Failed> {
    let mut details = answer(web, Request::MrShow { mr: mr.clone(), hide_git, hide_others }).await?;
    let split = Arc::new(silt_proto::view::split_mr(&mut details));
    let mut kept = web.mr_diffs.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    kept.retain(|_, (at, _)| at.elapsed() < MR_DIFF_FOR);
    kept.insert((mr, hide_git, hide_others), (Instant::now(), split.clone()));
    Ok((details, split))
}

/// A merge request's diff cut into its files: as last shown, else shown
/// again.
async fn mr_split(web: &Web, mr: String, hide: silt_log::Hide) -> Result<Arc<silt_proto::view::SplitDiff>, Failed> {
    let key = (mr, hide.git, hide.others);
    let kept = web.mr_diffs.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get(&key).cloned();
    match kept {
        Some((at, split)) if at.elapsed() < MR_DIFF_FOR => Ok(split),
        _ => Ok(mr_shown(web, key.0, key.1, key.2).await?.1),
    }
}

#[derive(Deserialize, Default)]
struct MrDiffQuery {
    #[serde(default)]
    offset: usize,
    limit: Option<usize>,
    filter: Option<String>,
    path: Option<String>,
}

/// A page of a merge request's files with their counts, and what they all
/// add up to (ADR 0193).
async fn mr_diff_stats(
    State(web): State<Web>,
    Path(mr): Path<String>,
    Query(query): Query<silt_proto::view::GitQuery>,
    Query(page): Query<MrDiffQuery>,
) -> HttpResponse {
    match mr_split(&web, mr, query.hide()).await {
        Ok(split) => {
            let page = silt_proto::view::StatsPage { offset: page.offset, limit: page.limit, filter: page.filter };
            Json(split.page(&page)).into_response()
        }
        Err(failed) => failed.into_response(),
    }
}

/// One file of a merge request's diff.
async fn mr_diff_file(
    State(web): State<Web>,
    Path(mr): Path<String>,
    Query(query): Query<silt_proto::view::GitQuery>,
    Query(asked): Query<MrDiffQuery>,
) -> HttpResponse {
    match mr_split(&web, mr, query.hide()).await {
        Ok(split) => Json(split.file(asked.path.as_deref().unwrap_or_default()).unwrap_or_default()).into_response(),
        Err(failed) => failed.into_response(),
    }
}

#[derive(Deserialize, Default)]
struct ApproveBody {
    #[serde(default)]
    keep: std::collections::BTreeMap<String, crate::protocol::MrSide>,
}

async fn approve(State(web): State<Web>, Path(mr): Path<String>, body: Option<Json<ApproveBody>>) -> HttpResponse {
    let keep = body.map(|Json(body)| body).unwrap_or_default().keep;
    ask(&web, Request::MrApprove { mr, keep }).await
}

#[derive(Deserialize, Default)]
struct Decline {
    reason: Option<String>,
}

async fn decline(State(web): State<Web>, Path(mr): Path<String>, body: Option<Json<Decline>>) -> HttpResponse {
    let reason = body.map(|Json(body)| body).unwrap_or_default().reason;
    ask(&web, Request::MrDecline { mr, reason }).await
}

#[derive(Deserialize)]
struct ChangesBody {
    reason: String,
}

async fn mr_request_changes(State(web): State<Web>, Path(mr): Path<String>, Json(body): Json<ChangesBody>) -> HttpResponse {
    ask(&web, Request::MrRequestChanges { mr, reason: body.reason }).await
}

#[derive(Deserialize)]
struct SeenBody {
    path: String,
    seen: bool,
}

async fn mr_seen(State(web): State<Web>, Path(mr): Path<String>, Json(body): Json<SeenBody>) -> HttpResponse {
    let answer = ask(&web, Request::MrSeen { mr: mr.clone(), path: body.path, seen: body.seen }).await;
    // Its stats pages carry each file's mark: the next is made from the request shown again.
    web.mr_diffs.lock().unwrap_or_else(std::sync::PoisonError::into_inner).retain(|(kept, _, _), _| *kept != mr);
    answer
}

#[derive(Deserialize, Default)]
struct GuideBody {
    #[serde(default)]
    text: Option<String>,
}

async fn mr_guide(State(web): State<Web>, Path(mr): Path<String>, body: Option<Json<GuideBody>>) -> HttpResponse {
    let GuideBody { text } = body.map(|Json(body)| body).unwrap_or_default();
    ask(&web, Request::MrGuide { mr, text }).await
}

#[derive(Deserialize, Default)]
struct Continue {
    #[serde(default)]
    agent: Option<String>,
    #[serde(default)]
    private: bool,
    #[serde(default)]
    turn: Option<usize>,
}

/// A fork in a checkout of its own, to start an agent in from the UI.
async fn fork(State(web): State<Web>, Path(thread): Path<String>, body: Option<Json<Continue>>) -> HttpResponse {
    let body = body.map(|Json(body)| body).unwrap_or_default();
    let request = |cwd| Request::Fork {
        thread: thread.clone(),
        cwd,
        here: false,
        agent: body.agent.clone(),
        private: body.private,
        turn: body.turn,
    };
    ask_in_clone(&web, &thread, request).await
}

async fn resume(State(web): State<Web>, Path(thread): Path<String>, body: Option<Json<Continue>>) -> HttpResponse {
    let agent = body.and_then(|Json(body)| body.agent);
    ask_in_clone(&web, &thread, |cwd| Request::Resume { thread: thread.clone(), cwd, here: false, agent }).await
}

async fn pull(State(web): State<Web>, Path(thread): Path<String>) -> HttpResponse {
    ask_in_clone(&web, &thread, |cwd| Request::Pull { thread: Some(thread.clone()), cwd }).await
}

#[derive(Deserialize)]
struct RevertBody {
    turn: usize,
}

async fn revert(State(web): State<Web>, Path(thread): Path<String>, Json(body): Json<RevertBody>) -> HttpResponse {
    ask(&web, Request::Revert { thread: Some(thread), cwd: PathBuf::new(), turn: body.turn }).await
}

async fn unrestorable(State(web): State<Web>, Path((thread, turn)): Path<(String, usize)>) -> HttpResponse {
    ask(&web, Request::Unrestorable { thread: Some(thread), cwd: PathBuf::new(), turn }).await
}

async fn record(State(web): State<Web>, Path(thread): Path<String>, Json(body): Json<PathQuery>) -> HttpResponse {
    ask(&web, Request::Record { thread: Some(thread), cwd: PathBuf::new(), path: body.path }).await
}

async fn recording(State(web): State<Web>, Path(thread): Path<String>, Query(query): Query<PathQuery>) -> HttpResponse {
    ask(&web, Request::Recording { thread, path: query.path }).await
}

async fn stop_recording(State(web): State<Web>, Path(thread): Path<String>, Json(body): Json<PathQuery>) -> HttpResponse {
    ask(&web, Request::StopRecording { thread, path: body.path }).await
}

#[derive(Deserialize, Default)]
struct NewMr {
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    summary: Option<String>,
}

async fn mr_create(State(web): State<Web>, Path(thread): Path<String>, body: Option<Json<NewMr>>) -> HttpResponse {
    let NewMr { title, summary } = body.map(|Json(body)| body).unwrap_or_default();
    ask_in_clone(&web, &thread, |cwd| Request::MrCreate { thread: Some(thread.clone()), cwd, title, summary }).await
}

#[derive(Deserialize)]
struct NewVisibility {
    visibility: silt_proto::Visibility,
}

async fn visibility(State(web): State<Web>, Path(thread): Path<String>, Json(body): Json<NewVisibility>) -> HttpResponse {
    let request = |cwd| Request::SetVisibility { cwd, thread: Some(thread.clone()), visibility: body.visibility };
    ask_in_clone(&web, &thread, request).await
}

#[derive(Deserialize)]
struct Share {
    user: String,
    #[serde(default)]
    remove: bool,
}

async fn share(State(web): State<Web>, Path(thread): Path<String>, Json(body): Json<Share>) -> HttpResponse {
    ask(&web, Request::ThreadShare { thread, user: body.user, remove: body.remove }).await
}

async fn trash(State(web): State<Web>) -> HttpResponse {
    ask(&web, Request::Trash).await
}

async fn thread_delete(State(web): State<Web>, Path(thread): Path<String>) -> HttpResponse {
    ask(&web, Request::ThreadDelete { thread }).await
}

async fn thread_restore(State(web): State<Web>, Path(thread): Path<String>) -> HttpResponse {
    ask(&web, Request::ThreadRestore { thread }).await
}

async fn thread_purge(State(web): State<Web>, Path(thread): Path<String>) -> HttpResponse {
    ask(&web, Request::ThreadPurge { thread }).await
}

#[derive(Deserialize)]
struct PathQuery {
    path: String,
}

async fn file_history(State(web): State<Web>, Path(thread): Path<String>, Query(query): Query<PathQuery>) -> HttpResponse {
    ask(&web, Request::FileHistory { thread, path: query.path }).await
}

async fn file_at(
    State(web): State<Web>,
    Path(thread): Path<String>,
    Query(query): Query<silt_proto::view::FileQuery>,
) -> HttpResponse {
    ask(&web, Request::FileAt { thread, query }).await
}

/// Other threads of the thread's repository that changed the path.
async fn in_flight(State(web): State<Web>, Path(thread): Path<String>, Query(query): Query<PathQuery>) -> HttpResponse {
    let caller = Some(thread.clone());
    ask_in_clone(&web, &thread, |cwd| Request::InFlight { cwd, path: query.path, thread: caller }).await
}

#[derive(Deserialize)]
struct ThreadSearch {
    q: String,
    #[serde(default)]
    limit: Option<u32>,
}

async fn thread_search(State(web): State<Web>, Path(thread): Path<String>, Query(query): Query<ThreadSearch>) -> HttpResponse {
    ask(&web, Request::HistorySearch { thread, query: query.q, limit: query.limit.unwrap_or(50) }).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_burst_of_listing_changes_is_said_at_once_then_once_a_spell() {
        let start = tokio::time::Instant::now();
        let mut listing = Spacer::default();
        assert!(listing.offer(start));
        assert_eq!(listing.due(), None);
        for ms in [10, 50, 200] {
            assert!(!listing.offer(start + Duration::from_millis(ms)));
        }
        assert_eq!(listing.due(), Some(start + LISTING_SPACED));
        listing.release(start + LISTING_SPACED);
        assert_eq!(listing.due(), None);
        assert!(!listing.offer(start + LISTING_SPACED + Duration::from_millis(1)));
        listing.release(start + LISTING_SPACED * 2);
        // After a quiet spell, the next goes at once again.
        assert!(listing.offer(start + LISTING_SPACED * 4));
        assert_eq!(listing.due(), None);
    }

    #[tokio::test]
    async fn a_one_time_code_gives_the_token_once() {
        let (events, _inbox) = mpsc::unbounded_channel();
        let codes = OneTimeCodes::default();
        let bus = broadcast::channel(1).0;
        let web = Web {
            doors: crate::route::Doors::one(crate::route::Door::new(events.clone(), events)),
            lan: None,
            themes: Arc::new(crate::front::Themes::new(
                std::path::Path::new("."),
                bus.clone(),
                crate::watch::Watchers::new(),
                false,
            )),
            bus,
            listing: Arc::default(),
            token: "secret".into(),
            port: 1,
            codes: codes.clone(),
            voice: Arc::new(Voice::new()),
            vendor: Arc::new(silt_vendor::Vendor::new(std::path::Path::new("vendor"))),
            frames: Arc::default(),
            room_peers: Arc::default(),
            room_mux: Arc::default(),
            mr_diffs: Arc::default(),
        };
        let info = WebInfo { port: 1, token: "secret".into(), codes, web: web.clone() };
        let url = info.one_time_url(None);
        assert!(!url.contains("secret"), "{url}");
        let code = url.split("code=").nth(1).expect("a code").to_owned();
        let trade = || exchange(State(web.clone()), Json(Exchange { code: code.clone() }));
        assert_eq!(trade().await.status(), StatusCode::OK);
        assert_eq!(trade().await.status(), StatusCode::UNAUTHORIZED, "a code works once");
    }

    #[tokio::test]
    async fn the_page_is_served_with_its_theme_while_the_core_takes_nothing() {
        // A build without the web UI has no page to serve.
        if silt_web::Assets::get("index.html").is_none() {
            return;
        }
        let data = tempfile::tempdir().expect("temp dir");
        let (events, mut inbox) = mpsc::unbounded_channel();
        let bus = broadcast::channel(1).0;
        let themes = crate::front::Themes::new(data.path(), bus.clone(), crate::watch::Watchers::new(), false);
        let web = Web {
            doors: crate::route::Doors::one(crate::route::Door::new(events.clone(), events)),
            lan: None,
            themes: Arc::new(themes),
            bus,
            listing: Arc::default(),
            token: "secret".into(),
            port: 1,
            codes: OneTimeCodes::default(),
            voice: Arc::new(Voice::new()),
            vendor: Arc::new(silt_vendor::Vendor::new(std::path::Path::new("vendor"))),
            frames: Arc::default(),
            room_peers: Arc::default(),
            room_mux: Arc::default(),
            mr_diffs: Arc::default(),
        };
        let request = HttpRequest::builder().uri("/").body(Body::empty()).expect("a request");
        let page = tokio::time::timeout(Duration::from_secs(5), asset(State(web), request)).await.expect("waits for no core");
        assert_eq!(page.status(), StatusCode::OK);
        let body = axum::body::to_bytes(page.into_body(), usize::MAX).await.expect("a body");
        assert!(String::from_utf8_lossy(&body).contains("<style id=\"silt-theme\">"), "the theme is in the page");
        assert!(inbox.try_recv().is_err(), "and the core was asked nothing");
    }

    #[tokio::test]
    async fn an_unchanged_listing_takes_no_turn_of_the_core() {
        let (events, mut inbox) = mpsc::unbounded_channel();
        let bus = broadcast::channel(1).0;
        let themes = crate::front::Themes::new(std::path::Path::new("."), bus.clone(), crate::watch::Watchers::new(), false);
        let listing: Arc<crate::listing::Listing> = Arc::default();
        let web = Web {
            doors: crate::route::Doors::one(crate::route::Door::new(events.clone(), events)),
            lan: None,
            themes: Arc::new(themes),
            bus,
            listing: Arc::clone(&listing),
            token: "secret".into(),
            port: 1,
            codes: OneTimeCodes::default(),
            voice: Arc::new(Voice::new()),
            vendor: Arc::new(silt_vendor::Vendor::new(std::path::Path::new("vendor"))),
            frames: Arc::default(),
            room_peers: Arc::default(),
            room_mux: Arc::default(),
            mr_diffs: Arc::default(),
        };
        // The core answers one listing.
        let answering = tokio::spawn(async move {
            let Some(crate::core::Event::Request(Request::Threads, reply)) = inbox.recv().await else {
                panic!("asked for something else");
            };
            let _ = reply.send(Response::ok(vec!["listed"]));
            inbox
        });
        let first = threads(State(web.clone()), axum::http::HeaderMap::new()).await;
        assert_eq!(first.status(), StatusCode::OK);
        let etag = first.headers()[header::ETAG].to_str().expect("a tag").to_owned();
        assert_eq!(&axum::body::to_bytes(first.into_body(), usize::MAX).await.expect("a body")[..], br#"["listed"]"#);
        let mut inbox = answering.await.expect("answered");

        let again = threads(State(web.clone()), axum::http::HeaderMap::new()).await;
        assert_eq!(again.status(), StatusCode::OK);
        let mut held = axum::http::HeaderMap::new();
        held.insert(header::IF_NONE_MATCH, etag.parse().expect("a header"));
        let unchanged = threads(State(web.clone()), held.clone()).await;
        assert_eq!(unchanged.status(), StatusCode::NOT_MODIFIED);
        assert!(inbox.try_recv().is_err(), "the core was asked nothing");

        listing.changed();
        let asked = tokio::spawn(async move { threads(State(web), held).await });
        let Some(crate::core::Event::Request(Request::Threads, reply)) = inbox.recv().await else {
            panic!("a change asks the core again");
        };
        let _ = reply.send(Response::ok(vec!["listed"]));
        assert_eq!(asked.await.expect("answered").status(), StatusCode::NOT_MODIFIED, "built again, but the same");
    }

    #[test]
    fn an_address_names_the_project_it_opens_on() {
        assert_eq!(project_query(None), "");
        assert_eq!(project_query(Some(std::path::Path::new("/home/me/my code/app"))), "?project=/home/me/my%20code/app");
        assert_eq!(project_query(Some(std::path::Path::new("/a&b=c#d"))), "?project=/a%26b%3Dc%23d");
    }

    #[test]
    fn the_next_daemon_serves_where_the_last_left_it_once() {
        let dir = tempfile::tempdir().expect("temp dir");
        assert_eq!(take_kept(dir.path()), None);
        let kept = KeptWeb { port: 41_843, token: "71c0a86dc2864e0d".to_owned() };
        silt_os::write_private(&dir.path().join(KEPT_WEB_FILE), &serde_json::to_vec(&kept).expect("encodes")).expect("writes");
        assert_eq!(take_kept(dir.path()), Some(kept));
        assert_eq!(take_kept(dir.path()), None);
    }

    #[test]
    fn tokens_match_only_exactly() {
        assert!(same_token("abc123", "abc123"));
        assert!(!same_token("abc124", "abc123"));
        assert!(!same_token("abc12", "abc123"), "a prefix is not the token");
        assert!(!same_token("abc1234", "abc123"));
        assert!(!same_token("", "abc123"));
    }
}

/// Whether the phone asking may make `request`; on the network listener,
/// a request with no phone behind it is refused outright (ADR 0112).
fn allowed_for_phone(lan: &crate::lan::Shared, request: &Request) -> Result<(), Failed> {
    let refused = |message: String| Failed { status: StatusCode::FORBIDDEN, message };
    let caller = crate::lan::CALLER.try_with(Clone::clone).map_err(|_| refused("this phone isn't paired".to_owned()))?;
    request
        .needs()
        .allowed(&caller.capabilities)
        .map_err(|needs| refused(format!("refused: this phone may not {needs}; give it more from Devices on {}", lan.machine)))
}

/// Lets in a paired phone's requests, by its session cookie, and only
/// changes sent by the app itself (ADR 0026's header and `Origin`).
async fn phone_authenticate(State(web): State<Web>, mut request: HttpRequest, next: Next) -> HttpResponse {
    let Some(lan) = web.lan.clone() else {
        return (StatusCode::UNAUTHORIZED, "not the network listener").into_response();
    };
    let unpaired = || {
        (StatusCode::UNAUTHORIZED, Json(json!({"error": "pair this phone again from Devices on the machine"}))).into_response()
    };
    let peer = request.extensions().get::<axum::extract::ConnectInfo<crate::lan::serve::Peer>>().map(|info| info.0);
    let caller = if let Some(token) = crate::lan::routes::cookie(request.headers(), crate::lan::routes::SESSION_COOKIE)
        && let Some(caller) = lan.phone_by_token(&token)
    {
        if let Some(peer) = peer {
            lan.bind_tailscale_node(&caller.phone, peer).await;
        }
        caller
    } else if let Some(peer) = peer
        && let Some(caller) = lan.phone_by_tailscale(peer).await
    {
        caller
    } else {
        return unpaired();
    };
    let reads = matches!(*request.method(), axum::http::Method::GET | axum::http::Method::HEAD);
    if !reads {
        let headers = request.headers();
        let sent_by_app = headers.get("x-silt-request").is_some_and(|value| value == "1");
        let host = headers.get(header::HOST).and_then(|value| value.to_str().ok()).unwrap_or_default();
        let same_origin = headers.get(header::ORIGIN).and_then(|value| value.to_str().ok()) == Some(&format!("https://{host}"));
        if !sent_by_app || !same_origin {
            return (StatusCode::FORBIDDEN, Json(json!({"error": "this request was sent from another site"}))).into_response();
        }
    }
    request.extensions_mut().insert(caller.clone());
    crate::lan::CALLER.scope(caller, next.run(request)).await
}

/// Which phone this is, what it may do, the key its pushes come with, and the
/// LAN/Tailscale URLs available for switching.
async fn lan_me(
    State(web): State<Web>,
    headers: axum::http::HeaderMap,
    axum::Extension(caller): axum::Extension<crate::lan::Caller>,
) -> HttpResponse {
    let Some(lan) = web.lan else { return StatusCode::NOT_FOUND.into_response() };
    let host = headers.get(header::HOST).and_then(|value| value.to_str().ok()).unwrap_or_default();
    let lan_url = lan.lan_origin();
    let tailscale = lan.tailscale_origin();
    let via = if tailscale.as_ref().is_some_and(|(url, _)| url.trim_start_matches("https://").eq_ignore_ascii_case(host))
        || lan.is_trusted_tailscale_host(host)
        || host
            .rsplit_once(':')
            .map_or(host, |(h, _)| h)
            .trim_matches(['[', ']'])
            .parse::<std::net::IpAddr>()
            .is_ok_and(crate::lan::tailscale::is_tailscale_ip)
    {
        "tailscale"
    } else {
        "lan"
    };
    let phones = lan.phones.read().expect("lock");
    let phone = phones.phones.iter().find(|phone| phone.id == caller.phone);
    Json(json!({
        "phone": caller.phone,
        "name": phone.map(|phone| phone.name.clone()),
        "machine": lan.machine,
        "capabilities": caller.capabilities,
        "notifies": phone.is_some_and(crate::lan::phones::Phone::has_push),
        "push_key": lan.push.public_key(),
        "via": via,
        "lan_url": lan_url,
        "tailscale_url": tailscale.as_ref().map(|(url, _)| url.clone()),
        "tailscale_https": tailscale.is_some_and(|(_, https)| https),
    }))
    .into_response()
}

#[derive(Deserialize)]
struct LanSwitch {
    target: String,
}

async fn lan_switch(
    State(web): State<Web>,
    axum::Extension(caller): axum::Extension<crate::lan::Caller>,
    Json(body): Json<LanSwitch>,
) -> HttpResponse {
    let Some(lan) = web.lan else { return StatusCode::NOT_FOUND.into_response() };
    match lan.issue_switch_url(&caller.phone, &body.target) {
        Ok(url) => Json(json!({ "url": url })).into_response(),
        Err(error) => (StatusCode::BAD_REQUEST, Json(json!({ "error": error }))).into_response(),
    }
}

async fn lan_push(
    State(web): State<Web>,
    axum::Extension(caller): axum::Extension<crate::lan::Caller>,
    Json(subscription): Json<crate::lan::Subscription>,
) -> HttpResponse {
    ask(&web, Request::LanPush { phone: caller.phone, subscription: Some(subscription) }).await
}

async fn lan_unpush(State(web): State<Web>, axum::Extension(caller): axum::Extension<crate::lan::Caller>) -> HttpResponse {
    ask(&web, Request::LanPush { phone: caller.phone, subscription: None }).await
}

async fn lan_status(State(web): State<Web>) -> HttpResponse {
    ask(&web, Request::LanStatus).await
}

#[derive(Deserialize)]
struct LanTurn {
    on: bool,
}

async fn lan_turn(State(web): State<Web>, Json(body): Json<LanTurn>) -> HttpResponse {
    ask(&web, Request::LanTurn { on: body.on }).await
}

#[derive(Deserialize)]
struct LanConfigure {
    #[serde(default)]
    scope: Option<crate::lan::LanScope>,
    #[serde(default)]
    tailscale_auto_allow: Option<bool>,
}

async fn lan_configure(State(web): State<Web>, Json(body): Json<LanConfigure>) -> HttpResponse {
    ask(&web, Request::LanConfigure { scope: body.scope, tailscale_auto_allow: body.tailscale_auto_allow }).await
}

#[derive(Deserialize)]
struct LanPair {
    #[serde(default)]
    capabilities: Option<silt_proto::Capabilities>,
}

async fn lan_pair(State(web): State<Web>, Json(body): Json<LanPair>) -> HttpResponse {
    ask(&web, Request::LanPair { capabilities: body.capabilities.unwrap_or(silt_proto::Capabilities::PHONE) }).await
}

#[derive(Deserialize)]
struct LanAnswer {
    allow: bool,
}

async fn lan_answer(State(web): State<Web>, Path(id): Path<String>, Json(body): Json<LanAnswer>) -> HttpResponse {
    ask(&web, Request::LanAnswer { ask: id, allow: body.allow }).await
}

#[derive(Deserialize)]
struct LanPhoneChange {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    capabilities: Option<silt_proto::Capabilities>,
}

async fn lan_phone_change(State(web): State<Web>, Path(id): Path<String>, Json(body): Json<LanPhoneChange>) -> HttpResponse {
    ask(&web, Request::LanPhoneChange { phone: id, name: body.name, capabilities: body.capabilities }).await
}

async fn lan_phone_revoke(State(web): State<Web>, Path(id): Path<String>) -> HttpResponse {
    ask(&web, Request::LanPhoneRevoke { phone: id }).await
}

async fn lan_forget(State(web): State<Web>) -> HttpResponse {
    ask(&web, Request::LanForget).await
}
