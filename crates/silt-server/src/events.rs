//! What changed, told to the hosted app's pages over `/app/api/events` as a
//! daemon's bus tells its own (ADR 0021, ADR 0203): each page subscribes to
//! the topics it shows and hears only what its person may read.

use std::collections::HashSet;
use std::time::Duration;

use axum::Router;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Extension, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use silt_proto::view::{BusSubscription, HostedEvent};
use silt_types::ThreadId;
use tokio::sync::broadcast;

use crate::app::Browser;
use crate::{Server, UserId};

/// How often a socket says it's alive when nothing changed, as a daemon's does.
const BEAT: Duration = Duration::from_secs(10);
/// Changes a socket may fall behind by before it's told it lagged.
pub(crate) const CAPACITY: usize = 1024;

/// What the server learned changed, for every page's socket to filter.
#[derive(Debug, Clone)]
pub(crate) enum Changed {
    /// A push stored deltas in these threads.
    Deltas(Vec<ThreadId>),
    /// A device's report of the thread's agent changed.
    Agent(ThreadId),
    /// Something was noted in the person's inbox.
    Inbox(UserId),
}

pub(crate) fn browser_routes() -> Router<Server> {
    Router::new().route("/app/api/events", get(events))
}

async fn events(
    State(server): State<Server>,
    Extension(browser): Extension<Browser>,
    headers: HeaderMap,
    upgrade: WebSocketUpgrade,
) -> Response {
    // A socket's handshake carries the session's cookie from any site's page; only Silt's own may listen.
    if !crate::pages::same_origin(&server, &headers) {
        return (StatusCode::FORBIDDEN, "this socket is for Silt's own pages").into_response();
    }
    let changes = server.shared.changes.subscribe();
    upgrade.on_upgrade(move |socket| serve(socket, server, browser.user, changes))
}

impl Server {
    /// Tells the pages listening what changed; nothing when none listens.
    pub(crate) fn changed(&self, change: Changed) {
        if self.shared.changes.receiver_count() > 0 {
            let _ = self.shared.changes.send(change);
        }
    }

    /// Moves the threads' version on, answering the listings waiting on it.
    pub(crate) fn threads_changed(&self) {
        self.shared.listed.send_modify(|version| *version += 1);
    }
}

async fn serve(mut socket: WebSocket, server: Server, user: UserId, mut changes: broadcast::Receiver<Changed>) {
    let mut topics: HashSet<String> = HashSet::new();
    let mut beat = tokio::time::interval_at(tokio::time::Instant::now() + BEAT, BEAT);
    beat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        let heard = tokio::select! {
            _ = beat.tick() => vec![HostedEvent::Beat],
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
            change = changes.recv() => match change {
                Ok(change) => events_of(&server, user, change).await,
                Err(broadcast::error::RecvError::Lagged(_)) => vec![HostedEvent::Lagged],
                Err(broadcast::error::RecvError::Closed) => return,
            },
        };
        for event in heard.into_iter().filter(|event| event.topic().is_none_or(|topic| topics.contains(&topic))) {
            let Ok(text) = serde_json::to_string(&event) else { continue };
            if socket.send(Message::Text(text.into())).await.is_err() {
                return;
            }
        }
    }
}

/// What `user` may hear of `change`: nothing of a thread they don't see.
async fn events_of(server: &Server, user: UserId, change: Changed) -> Vec<HostedEvent> {
    match change {
        Changed::Inbox(to) if to == user => vec![HostedEvent::Inbox],
        Changed::Inbox(_) => Vec::new(),
        Changed::Deltas(threads) => {
            let Ok(viewer) = server.viewer(user).await else { return Vec::new() };
            let seen: Vec<HostedEvent> = threads
                .into_iter()
                .filter(|thread| viewer.sees_thread(*thread))
                .map(|thread| HostedEvent::Thread { thread: thread.to_string(), deltas: 0 })
                .collect();
            if seen.is_empty() {
                return seen;
            }
            seen.into_iter().chain([HostedEvent::Threads, HostedEvent::Mrs]).collect()
        }
        Changed::Agent(thread) => {
            let Ok(viewer) = server.viewer(user).await else { return Vec::new() };
            if !viewer.sees_thread(thread) {
                return Vec::new();
            }
            let (agent, _) = crate::relayed::agent_of(server, thread).await;
            vec![HostedEvent::Agent { thread: thread.to_string(), status: agent.map(Box::new) }]
        }
    }
}
