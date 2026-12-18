//! What the network listeners answer before a phone is paired (ADR 0112):
//! the certificate over plain HTTP, and pairing over HTTPS.

use std::sync::Arc;

use axum::Router;
use axum::extract::{ConnectInfo, Path, Query, Request, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::get;
use serde::Deserialize;

use super::pages::{self, Platform};
use super::phones::{self, AskState};
use super::{Shared, now_ms};

/// The cookie a paired phone's requests carry.
pub(crate) const SESSION_COOKIE: &str = "silt_lan";
/// The cookie that ties a phone's ask to its browser while it waits.
const ASK_COOKIE: &str = "silt_lan_ask";
/// How long a phone stays signed in without opening Silt: 400 days, the
/// most browsers keep a cookie.
const SESSION_SECONDS: u32 = 400 * 24 * 60 * 60;

pub(crate) fn cookie(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .find(|(key, _)| *key == name)
        .map(|(_, value)| value.to_owned())
}

fn user_agent(headers: &HeaderMap) -> &str {
    headers.get(header::USER_AGENT).and_then(|value| value.to_str().ok()).unwrap_or_default()
}

#[derive(Deserialize)]
struct For {
    #[serde(default, rename = "for")]
    platform: Option<String>,
}

/// The plain-HTTP port's: only the authority's certificate and its page.
pub(crate) fn trust_routes(shared: Arc<Shared>) -> Router {
    Router::new()
        .route("/", get(|| async { Redirect::to("/trust") }))
        .route("/trust", get(trust))
        .route("/silt-ca.crt", get(certificate))
        .route("/silt.mobileconfig", get(profile))
        .route("/fonts/{name}", get(pages::font))
        .with_state(shared)
}

fn authority(shared: &Shared) -> Option<(Vec<u8>, String)> {
    shared.authority.read().expect("lock").clone()
}

fn off() -> Response {
    (StatusCode::SERVICE_UNAVAILABLE, "phones on this network are turned off").into_response()
}

async fn trust(State(shared): State<Arc<Shared>>, headers: HeaderMap, Query(asked): Query<For>) -> Response {
    let Some((_, fingerprint)) = authority(&shared) else { return off() };
    let platform = match asked.platform.as_deref() {
        Some("android") => Platform::Android,
        Some("apple") => Platform::Apple,
        _ => Platform::of(user_agent(&headers)),
    };
    pages::trust(&shared.machine, shared.person.as_deref(), &fingerprint, platform)
}

async fn certificate(State(shared): State<Arc<Shared>>) -> Response {
    let Some((der, _)) = authority(&shared) else { return off() };
    (
        [
            (header::CONTENT_TYPE, "application/x-x509-ca-cert"),
            (header::CONTENT_DISPOSITION, "attachment; filename=\"silt-ca.crt\""),
        ],
        der,
    )
        .into_response()
}

async fn profile(State(shared): State<Arc<Shared>>) -> Response {
    let Some((der, _)) = authority(&shared) else { return off() };
    (
        [
            (header::CONTENT_TYPE, "application/x-apple-aspen-config"),
            (header::CONTENT_DISPOSITION, "attachment; filename=\"silt.mobileconfig\""),
        ],
        pages::mobileconfig(&shared.machine, &shared.label(), &der),
    )
        .into_response()
}

#[derive(Deserialize)]
struct Typed {
    #[serde(default)]
    code: Option<String>,
}

/// Pairing and origin-switch handoff, on the HTTPS listener: no phone has a session yet.
pub(crate) fn pair_routes(shared: Arc<Shared>) -> Router {
    Router::new()
        .route("/pair", get(enter))
        .route("/pair/{code}", get(pair))
        .route("/switch/{token}", get(switch_origin))
        .route("/fonts/{name}", get(pages::font))
        .with_state(shared)
}

async fn enter(Query(typed): Query<Typed>) -> Response {
    match typed.code.map(|code| phones::normalized(&code)).filter(|code| !code.is_empty()) {
        Some(code) => Redirect::to(&format!("/pair/{code}")).into_response(),
        None => pages::enter(None),
    }
}

/// The certificate page on the host the phone came by, which `known_host`
/// has checked is this machine's own name or address; `None` when the phone
/// already arrived over trusted Tailscale HTTPS.
fn trust_url(headers: &HeaderMap, shared: &Shared) -> Option<String> {
    let host = headers.get(header::HOST).and_then(|value| value.to_str().ok()).unwrap_or_default();
    if shared.is_trusted_tailscale_host(host) {
        return None;
    }
    Some(format!("http://{}:{}/trust", without_port(host), shared.port() + 1))
}

async fn switch_origin(
    State(shared): State<Arc<Shared>>,
    ConnectInfo(peer): ConnectInfo<super::serve::Peer>,
    Path(token): Path<String>,
) -> Response {
    let Some(session_token) = shared.claim_switch(&token, peer).await else {
        return pages::switch_expired(&shared.machine);
    };
    let mut response = Redirect::to("/needs-you").into_response();
    let (name, value) = set_cookie(SESSION_COOKIE, &session_token, "/", SESSION_SECONDS);
    if let Ok(value) = value.parse() {
        response.headers_mut().append(name, value);
    }
    response
}

fn without_port(host: &str) -> &str {
    host.rsplit_once(':')
        .filter(|(name, port)| !port.is_empty() && port.bytes().all(|byte| byte.is_ascii_digit()) && !name.ends_with(':'))
        .map_or(host, |(name, _)| name)
}

fn set_cookie(name: &str, value: &str, path: &str, seconds: u32) -> (header::HeaderName, String) {
    (header::SET_COOKIE, format!("{name}={value}; Path={path}; Max-Age={seconds}; HttpOnly; Secure; SameSite=Lax"))
}

/// A phone opened a code: it asks, then waits here, looking again every
/// couple of seconds, until the person answers on the machine.
async fn pair(
    State(shared): State<Arc<Shared>>,
    ConnectInfo(peer): ConnectInfo<super::serve::Peer>,
    headers: HeaderMap,
    Path(code): Path<String>,
) -> Response {
    let now = now_ms();
    let platform = Platform::of(user_agent(&headers));
    let trust = trust_url(&headers, &shared);
    // Paired already (by cookie or WireGuard-verified Tailscale node): opening the link again says so.
    if let Some(caller) = cookie(&headers, SESSION_COOKIE).and_then(|token| shared.phone_by_token(&token)) {
        shared.bind_tailscale_node(&caller.phone, peer).await;
        return pages::paired(&shared.machine, platform, &describe(caller.capabilities), trust.as_deref());
    }
    if let Some(caller) = shared.phone_by_tailscale(peer).await {
        return pages::paired(&shared.machine, platform, &describe(caller.capabilities), trust.as_deref());
    }
    if let Some(claim) = cookie(&headers, ASK_COOKIE) {
        let mut pairing = shared.pairing.lock().expect("lock");
        if let Some(ask) = pairing.claimed(&claim, now) {
            let shown = phones::shown(&ask.code);
            match &mut ask.state {
                AskState::Waiting => return pages::waiting(&shared.machine, shared.person.as_deref(), &shown),
                AskState::Denied => return pages::denied(&shared.machine),
                AskState::Allowed { token, phone } => {
                    let (token, phone) = (token.take(), phone.clone());
                    drop(pairing);
                    let can = shared
                        .phones
                        .read()
                        .expect("lock")
                        .phones
                        .iter()
                        .find(|found| found.id == phone)
                        .map(|found| found.capabilities);
                    let mut response =
                        pages::paired(&shared.machine, platform, &can.map(describe).unwrap_or_default(), trust.as_deref());
                    if let Some(token) = token {
                        let headers = response.headers_mut();
                        for (name, value) in
                            [set_cookie(SESSION_COOKIE, &token, "/", SESSION_SECONDS), set_cookie(ASK_COOKIE, "", "/pair", 0)]
                        {
                            if let Ok(value) = value.parse() {
                                headers.append(name, value);
                            }
                        }
                    }
                    return response;
                }
            }
        }
    }
    let ts_peer = shared.tailscale_peer(peer).await;
    let from = match &ts_peer {
        Some(ts) => format!("{} ({})", ts.node_name, peer.remote.ip()),
        None => peer.remote.ip().to_string(),
    };
    let tailscale = ts_peer.map(|ts| (ts.node_id, ts.login, ts.node_name));
    let asked = shared.pairing.lock().expect("lock").ask(&code, phones::describe(user_agent(&headers)), from, tailscale, now);
    match asked {
        Ok((claim, ask)) => {
            shared.announce();
            let mut response = pages::waiting(&shared.machine, shared.person.as_deref(), &phones::shown(&ask.code));
            let (name, value) = set_cookie(ASK_COOKIE, &claim, "/pair", 600);
            if let Ok(value) = value.parse() {
                response.headers_mut().append(name, value);
            }
            response
        }
        Err(_) => pages::used_up(&shared.machine),
    }
}

/// What a phone may do, in words.
pub(crate) fn describe(capabilities: silt_proto::Capabilities) -> String {
    let mut can = Vec::new();
    if capabilities.answer_permissions {
        can.push("answer permissions");
    }
    if capabilities.send_prompts {
        can.push("send prompts");
    }
    if capabilities.run_agents {
        can.push("start and stop agents");
    }
    if capabilities.review {
        can.push("review merge requests");
    }
    if capabilities.sample {
        can.push("ask an agent a page's question");
    }
    if capabilities.page_tools {
        can.push("call your page connectors");
    }
    match can.as_slice() {
        [] => "read your threads".to_owned(),
        [one] => (*one).to_owned(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

/// Refuses requests to any host but this machine's name and addresses, so
/// a page elsewhere can't reach the listener through DNS rebinding.
pub(crate) async fn known_host(State(shared): State<Arc<Shared>>, request: Request, next: Next) -> Response {
    let host = request.headers().get(header::HOST).and_then(|value| value.to_str().ok()).map(str::to_ascii_lowercase);
    if host.is_some_and(|host| shared.hosts().contains(&host)) {
        next.run(request).await
    } else {
        (StatusCode::FORBIDDEN, "unexpected host").into_response()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_a_phone_may_do_reads_as_a_list() {
        assert_eq!(describe(silt_proto::Capabilities::PHONE), "answer permissions and review merge requests");
        assert_eq!(describe(silt_proto::Capabilities::default()), "read your threads");
    }

    #[test]
    fn a_host_loses_its_port_but_keeps_its_address() {
        assert_eq!(without_port("silt-workstation-6f6d.local:7419"), "silt-workstation-6f6d.local");
        assert_eq!(without_port("192.168.1.23:7419"), "192.168.1.23");
        assert_eq!(without_port("[fe80::1]:7419"), "[fe80::1]");
        assert_eq!(without_port("[fe80::1]"), "[fe80::1]");
        assert_eq!(without_port("silt-workstation-6f6d.local"), "silt-workstation-6f6d.local");
    }

    #[test]
    fn cookies_are_read_by_name() {
        let mut headers = HeaderMap::new();
        headers.insert(header::COOKIE, "a=1; silt_lan=tok; b=2".parse().unwrap());
        assert_eq!(cookie(&headers, SESSION_COOKIE).as_deref(), Some("tok"));
        assert_eq!(cookie(&headers, ASK_COOKIE), None);
    }
}
