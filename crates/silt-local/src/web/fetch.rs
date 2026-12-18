//! `web_fetch`: one HTTP(S) URL, as Markdown from HTML, text or JSON.
//!
//! Through the proxy the environment names, when it names one, as a
//! sandboxed agent's requests must pass the sandbox's gateway (ADR 0093);
//! that proxy then decides what may be reached. Without one, each hop's
//! host is resolved here, refused unless all its addresses are global, and
//! the connection pinned to those addresses so the name can't resolve
//! elsewhere between the check and the connection. Redirects are followed
//! here, one hop at a time, so each is checked the same way.

use std::net::{IpAddr, SocketAddr};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use reqwest::Url;
use reqwest::header::{ACCEPT, CONTENT_TYPE, LOCATION};

use super::address::Addresses;
use super::markdown::html_to_markdown;

pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);
pub const MOST_TIMEOUT: Duration = Duration::from_secs(120);
const MOST_BYTES: usize = 5 << 20;
const MOST_REDIRECTS: usize = 10;
/// Markdown first, as some sites, Cloudflare's among them, serve it to
/// agents; JSON and text above anything else, for APIs that answer only those.
const ACCEPTED: &str = "text/markdown, text/html;q=0.9, text/plain;q=0.8, application/json;q=0.8, */*;q=0.1";
const AGENT: &str = concat!("Mozilla/5.0 (compatible; silt-local/", env!("CARGO_PKG_VERSION"), "; +https://silt.dev)");
/// Pages kept a while, so paging through one reads the same text.
const KEPT_PAGES: usize = 8;
const KEPT_FOR: Duration = Duration::from_secs(300);

/// The proxies the environment names, by the scheme they carry.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Proxies {
    pub http: Option<String>,
    pub https: Option<String>,
}

impl Proxies {
    pub fn from_env() -> Self {
        Self::from_lookup(|name| std::env::var(name).ok())
    }

    fn from_lookup(lookup: impl Fn(&str) -> Option<String>) -> Self {
        let first = |names: &[&str]| names.iter().find_map(|name| lookup(name).filter(|value| !value.trim().is_empty()));
        let all = first(&["ALL_PROXY", "all_proxy"]);
        Self {
            http: first(&["HTTP_PROXY", "http_proxy"]).or_else(|| all.clone()),
            https: first(&["HTTPS_PROXY", "https_proxy"]).or(all),
        }
    }

    /// The proxy for a URL with `scheme`. `NO_PROXY` isn't heeded: a host
    /// it names would otherwise be reached past the proxy, unchecked.
    fn for_scheme(&self, scheme: &str) -> Option<&str> {
        match scheme {
            "https" => self.https.as_deref(),
            _ => self.http.as_deref(),
        }
    }
}

/// How fetches reach the web.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Network {
    pub proxies: Proxies,
    pub addresses: Addresses,
}

impl Network {
    pub fn from_env() -> Self {
        Self { proxies: Proxies::from_env(), addresses: Addresses::Global }
    }
}

/// A fetch the model asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fetch {
    pub url: String,
    pub timeout: Duration,
}

/// What a body is read as.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BodyKind {
    Html,
    Markdown,
    Text,
}

impl BodyKind {
    /// By its `Content-Type`, else by its first bytes. A body that isn't
    /// text has none.
    fn of(content_type: Option<&str>, head: &[u8]) -> Option<Self> {
        let Some(content_type) = content_type else {
            return Self::sniffed(head);
        };
        let mime = content_type.split(';').next().unwrap_or_default().trim().to_ascii_lowercase();
        match mime.as_str() {
            "" => Self::sniffed(head),
            "text/html" | "application/xhtml+xml" => Some(Self::Html),
            "text/markdown" | "text/x-markdown" => Some(Self::Markdown),
            "application/json"
            | "application/xml"
            | "application/javascript"
            | "application/ecmascript"
            | "application/x-ndjson"
            | "application/toml"
            | "application/yaml"
            | "application/x-yaml" => Some(Self::Text),
            _ if mime.starts_with("text/") || mime.ends_with("+json") || mime.ends_with("+xml") => Some(Self::Text),
            _ => None,
        }
    }

    fn sniffed(head: &[u8]) -> Option<Self> {
        if head.contains(&0) {
            return None;
        }
        let start = String::from_utf8_lossy(&head[..head.len().min(512)]).trim_start().to_ascii_lowercase();
        if start.starts_with("<!doctype html") || start.starts_with("<html") {
            Some(Self::Html)
        } else if std::str::from_utf8(head).is_ok() || head.len() >= MOST_BYTES {
            Some(Self::Text)
        } else {
            None
        }
    }

    fn said(self) -> &'static str {
        match self {
            Self::Html => "HTML, as Markdown",
            Self::Markdown => "Markdown",
            Self::Text => "text",
        }
    }
}

/// A page fetched.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fetched {
    /// Where it ended up, after redirects.
    pub url: Url,
    pub status: u16,
    pub kind: BodyKind,
    pub title: Option<String>,
    pub text: String,
    /// It was longer than [`MOST_BYTES`], and only that much was read.
    pub cut: bool,
}

impl Fetched {
    pub fn succeeded(&self) -> bool {
        (200..300).contains(&self.status)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum FetchError {
    #[error("{0} isn't a URL")]
    NotUrl(String),
    #[error("only http:// and https:// URLs can be fetched, not {0}:")]
    Scheme(String),
    #[error("URLs with a user name or password in them aren't fetched")]
    Credentials,
    #[error("{host} is {why}, which web_fetch doesn't reach; `run` with curl can, if the person allows it")]
    Refused { host: String, why: &'static str },
    #[error("couldn't find {host}: {why}")]
    Unresolved { host: String, why: String },
    #[error("more than {MOST_REDIRECTS} redirects")]
    Redirects,
    #[error("the page redirected without saying where to")]
    NowhereToGo,
    #[error("it's {0}, not text; web_fetch reads only HTML, text and JSON")]
    NotText(String),
    #[error("no answer within {0} seconds")]
    Timeout(u64),
    #[error("{0}")]
    Failed(String),
}

/// A URL the model gave, if it's one `web_fetch` may ask for.
pub fn checked_url(raw: &str) -> Result<Url, FetchError> {
    let url = Url::parse(raw.trim()).map_err(|_| FetchError::NotUrl(raw.trim().to_owned()))?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(FetchError::Scheme(url.scheme().to_owned()));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(FetchError::Credentials);
    }
    if url.host_str().is_none_or(str::is_empty) {
        return Err(FetchError::NotUrl(raw.trim().to_owned()));
    }
    Ok(url)
}

/// A file on GitHub as its raw text rather than the page around it.
fn github_raw(url: Url) -> Url {
    if url.host_str() != Some("github.com") {
        return url;
    }
    let parts: Vec<&str> = url.path().trim_start_matches('/').splitn(5, '/').collect();
    match parts.as_slice() {
        [owner, repo, "blob", reference, path] if !path.is_empty() => {
            Url::parse(&format!("https://raw.githubusercontent.com/{owner}/{repo}/{reference}/{path}")).unwrap_or(url)
        }
        _ => url,
    }
}

/// Where a redirect from `from` to `location` goes, if it may.
fn next_hop(from: &Url, location: &str) -> Result<Url, FetchError> {
    let next = from.join(location.trim()).map_err(|_| FetchError::NotUrl(location.trim().to_owned()))?;
    checked_url(next.as_str())
}

fn is_redirect(status: u16) -> bool {
    matches!(status, 301 | 302 | 303 | 307 | 308)
}

/// Why `ip` is refused, if it is.
fn refusal(addresses: Addresses, ip: IpAddr) -> Option<&'static str> {
    if addresses.allows(ip) {
        None
    } else if ip.is_loopback() {
        Some("this machine")
    } else {
        Some("a private or reserved address")
    }
}

/// A client for one hop to `url`: through the proxy, or pinned to the
/// host's checked addresses.
async fn client_for(network: &Network, url: &Url) -> Result<reqwest::Client, FetchError> {
    let builder = reqwest::Client::builder().redirect(reqwest::redirect::Policy::none()).user_agent(AGENT);
    let failed = |error: reqwest::Error| FetchError::Failed(error.to_string());
    if let Some(proxy) = network.proxies.for_scheme(url.scheme()) {
        let proxy = reqwest::Proxy::all(proxy).map_err(|_| FetchError::Failed("the environment's proxy isn't a URL".into()))?;
        return builder.proxy(proxy).build().map_err(failed);
    }
    let builder = builder.no_proxy();
    let port = url.port_or_known_default().unwrap_or(443);
    let host = match url.host() {
        Some(url::Host::Domain(host)) => host.to_owned(),
        Some(url::Host::Ipv4(ip)) => return checked_ip(network.addresses, IpAddr::V4(ip), builder),
        Some(url::Host::Ipv6(ip)) => return checked_ip(network.addresses, IpAddr::V6(ip), builder),
        None => return Err(FetchError::NotUrl(url.to_string())),
    };
    if network.addresses.refuses_name(&host) {
        return Err(FetchError::Refused { host, why: "this machine" });
    }
    let found: Vec<SocketAddr> = tokio::net::lookup_host((host.as_str(), port))
        .await
        .map_err(|error| FetchError::Unresolved { host: host.clone(), why: error.to_string() })?
        .collect();
    if found.is_empty() {
        return Err(FetchError::Unresolved { host, why: "it has no address".into() });
    }
    if let Some(why) = found.iter().find_map(|address| refusal(network.addresses, address.ip())) {
        return Err(FetchError::Refused { host, why });
    }
    builder.resolve_to_addrs(&host, &found).build().map_err(failed)
}

fn checked_ip(addresses: Addresses, ip: IpAddr, builder: reqwest::ClientBuilder) -> Result<reqwest::Client, FetchError> {
    if let Some(why) = refusal(addresses, ip) {
        return Err(FetchError::Refused { host: ip.to_string(), why });
    }
    builder.build().map_err(|error| FetchError::Failed(error.to_string()))
}

static KEPT: Mutex<Vec<(Url, Instant, Fetched)>> = Mutex::new(Vec::new());

fn kept(url: &Url) -> Option<Fetched> {
    let mut kept = KEPT.lock().ok()?;
    kept.retain(|(_, at, _)| at.elapsed() < KEPT_FOR);
    kept.iter().find(|(kept, _, _)| kept == url).map(|(_, _, fetched)| fetched.clone())
}

fn keep(url: Url, fetched: &Fetched) {
    if let Ok(mut kept) = KEPT.lock() {
        kept.retain(|(kept, _, _)| *kept != url);
        if kept.len() >= KEPT_PAGES {
            kept.remove(0);
        }
        kept.push((url, Instant::now(), fetched.clone()));
    }
}

/// Fetches `request.url` within its timeout, following redirects.
pub async fn fetch(network: &Network, request: &Fetch) -> Result<Fetched, FetchError> {
    let url = github_raw(checked_url(&request.url)?);
    if let Some(fetched) = kept(&url) {
        return Ok(fetched);
    }
    let timeout = request.timeout.min(MOST_TIMEOUT);
    let fetched = tokio::time::timeout(timeout, follow(network, url.clone()))
        .await
        .map_err(|_| FetchError::Timeout(timeout.as_secs()))??;
    if fetched.succeeded() {
        keep(url, &fetched);
    }
    Ok(fetched)
}

async fn follow(network: &Network, mut url: Url) -> Result<Fetched, FetchError> {
    for _ in 0..=MOST_REDIRECTS {
        let client = client_for(network, &url).await?;
        let response = client
            .get(url.clone())
            .header(ACCEPT, ACCEPTED)
            .send()
            .await
            .map_err(|error| FetchError::Failed(error.without_url().to_string()))?;
        let status = response.status().as_u16();
        if is_redirect(status) {
            let location = response.headers().get(LOCATION).and_then(|location| location.to_str().ok());
            url = next_hop(&url, location.ok_or(FetchError::NowhereToGo)?)?;
            continue;
        }
        return read(url, status, response).await;
    }
    Err(FetchError::Redirects)
}

async fn read(url: Url, status: u16, mut response: reqwest::Response) -> Result<Fetched, FetchError> {
    let content_type = response
        .headers()
        .get(CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned)
        .filter(|value| !value.is_empty());
    if let Some(content_type) = &content_type
        && BodyKind::of(Some(content_type), b"").is_none()
    {
        return Err(FetchError::NotText(content_type.clone()));
    }
    let mut body = Vec::new();
    let mut cut = false;
    while let Some(chunk) = response.chunk().await.map_err(|error| FetchError::Failed(error.without_url().to_string()))? {
        let room = MOST_BYTES - body.len();
        if chunk.len() > room {
            body.extend_from_slice(&chunk[..room]);
            cut = true;
            break;
        }
        body.extend_from_slice(&chunk);
    }
    let kind = BodyKind::of(content_type.as_deref(), &body)
        .ok_or_else(|| FetchError::NotText(content_type.unwrap_or_else(|| "binary".into())))?;
    let text = String::from_utf8_lossy(&body);
    let (title, text) = match kind {
        BodyKind::Html => {
            let (html, address) = (text.into_owned(), url.to_string());
            // Parsing a few megabytes of HTML takes long enough to hold up the agent's other work.
            let page = tokio::task::spawn_blocking(move || html_to_markdown(&html, Some(&address)))
                .await
                .map_err(|error| FetchError::Failed(format!("couldn't read the page: {error}")))?;
            (page.title, page.markdown)
        }
        BodyKind::Markdown | BodyKind::Text => (None, text.into_owned()),
    };
    Ok(Fetched { url, status, kind, title, text, cut })
}

/// A part of `text`, `window` characters long from `offset`, ending at a
/// line's end when one is near, and where it ended.
fn window_of(text: &str, offset: usize, window: usize) -> (&str, usize) {
    let start = text.char_indices().nth(offset).map_or(text.len(), |(at, _)| at);
    let rest = &text[start..];
    let Some((cut, _)) = rest.char_indices().nth(window) else {
        return (rest, offset + rest.chars().count());
    };
    let taken = &rest[..cut];
    let line_end = taken.rfind('\n').filter(|at| *at >= cut * 4 / 5).map_or(cut, |at| at + 1);
    let taken = &rest[..line_end];
    (taken, offset + taken.chars().count())
}

/// What the model is told of a page: `window` characters of it from
/// `offset`, and how to read on.
pub fn page_text(fetched: &Fetched, offset: usize, window: usize) -> String {
    let total = fetched.text.chars().count();
    let mut said = format!("URL: {}\n", fetched.url);
    if !fetched.succeeded() {
        said.push_str(&format!("Status: {}\n", fetched.status));
    }
    if let Some(title) = &fetched.title {
        said.push_str(&format!("Title: {title}\n"));
    }
    said.push_str(&format!("Read as: {}\n\n", fetched.kind.said()));
    if total == 0 {
        said.push_str("(the page has no text)");
        return said;
    }
    if offset >= total {
        said.push_str(&format!("[offset {offset} is past the end: the page has {total} characters]"));
        return said;
    }
    let (part, end) = window_of(&fetched.text, offset, window);
    said.push_str(part.trim_end());
    if offset > 0 || end < total {
        said.push_str(&format!("\n\n[characters {offset}–{end} of {total}"));
        if end < total {
            said.push_str(&format!("; call web_fetch again with offset {end} for more"));
        }
        said.push(']');
    }
    if fetched.cut {
        said.push_str(&format!("\n[the page is longer than {} MB; only its beginning was read]", MOST_BYTES >> 20));
    }
    said
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    #[test]
    fn only_plain_http_and_https_urls_are_fetched() {
        assert!(checked_url("https://example.com/a?b=c").is_ok());
        assert!(checked_url(" http://example.com ").is_ok());
        assert_eq!(checked_url("file:///etc/passwd"), Err(FetchError::Scheme("file".into())));
        assert_eq!(checked_url("ftp://example.com"), Err(FetchError::Scheme("ftp".into())));
        assert_eq!(checked_url("https://user:pw@example.com"), Err(FetchError::Credentials));
        assert_eq!(checked_url("https://token@example.com"), Err(FetchError::Credentials));
        assert_eq!(checked_url("example.com"), Err(FetchError::NotUrl("example.com".into())));
    }

    #[test]
    fn a_github_file_is_fetched_raw() {
        let raw = |url: &str| github_raw(Url::parse(url).expect("a URL")).to_string();
        assert_eq!(
            raw("https://github.com/rust-lang/rust/blob/master/src/main.rs?plain=1#L3"),
            "https://raw.githubusercontent.com/rust-lang/rust/master/src/main.rs"
        );
        assert_eq!(raw("https://github.com/rust-lang/rust"), "https://github.com/rust-lang/rust");
        assert_eq!(raw("https://github.com/a/b/tree/main/src"), "https://github.com/a/b/tree/main/src");
        assert_eq!(raw("https://gitlab.com/a/b/blob/main/x"), "https://gitlab.com/a/b/blob/main/x");
    }

    #[test]
    fn redirects_are_checked_like_the_first_url() {
        let from = Url::parse("https://example.com/a/b").expect("a URL");
        assert_eq!(next_hop(&from, "/c").map(|url| url.to_string()), Ok("https://example.com/c".into()));
        assert_eq!(next_hop(&from, "d").map(|url| url.to_string()), Ok("https://example.com/a/d".into()));
        assert_eq!(next_hop(&from, "//other.org/x").map(|url| url.to_string()), Ok("https://other.org/x".into()));
        assert_eq!(next_hop(&from, "file:///etc/passwd"), Err(FetchError::Scheme("file".into())));
        assert_eq!(next_hop(&from, "https://u:p@example.com/"), Err(FetchError::Credentials));
        assert!(is_redirect(301) && is_redirect(308) && !is_redirect(304) && !is_redirect(300));
    }

    #[test]
    fn only_text_is_read() {
        assert_eq!(BodyKind::of(Some("text/html; charset=utf-8"), b""), Some(BodyKind::Html));
        assert_eq!(BodyKind::of(Some("application/xhtml+xml"), b""), Some(BodyKind::Html));
        assert_eq!(BodyKind::of(Some("text/markdown"), b""), Some(BodyKind::Markdown));
        assert_eq!(BodyKind::of(Some("application/json"), b""), Some(BodyKind::Text));
        assert_eq!(BodyKind::of(Some("application/vnd.github+json"), b""), Some(BodyKind::Text));
        assert_eq!(BodyKind::of(Some("application/rss+xml"), b""), Some(BodyKind::Text));
        assert_eq!(BodyKind::of(Some("text/css"), b""), Some(BodyKind::Text));
        assert_eq!(BodyKind::of(Some("image/png"), b""), None);
        assert_eq!(BodyKind::of(Some("application/pdf"), b""), None);
        assert_eq!(BodyKind::of(Some("application/octet-stream"), b""), None);
        assert_eq!(BodyKind::of(None, b"  <!DOCTYPE html><html>"), Some(BodyKind::Html));
        assert_eq!(BodyKind::of(None, b"just words"), Some(BodyKind::Text));
        assert_eq!(BodyKind::of(None, b"\x89PNG\r\n\x1a\n\0\0"), None);
    }

    #[test]
    fn proxies_come_from_the_environment() {
        let env = |pairs: &[(&str, &str)]| {
            let pairs: HashMap<String, String> = pairs.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect();
            Proxies::from_lookup(move |name| pairs.get(name).cloned())
        };
        let sandbox = env(&[("HTTPS_PROXY", "http://127.0.0.1:3128"), ("http_proxy", "http://127.0.0.1:3128")]);
        assert_eq!(sandbox.for_scheme("https"), Some("http://127.0.0.1:3128"));
        assert_eq!(sandbox.for_scheme("http"), Some("http://127.0.0.1:3128"));
        let all = env(&[("ALL_PROXY", "socks5://p:1080"), ("HTTP_PROXY", " ")]);
        assert_eq!(all.for_scheme("http"), Some("socks5://p:1080"));
        assert_eq!(env(&[]), Proxies::default());
    }

    fn fetched(text: &str) -> Fetched {
        Fetched {
            url: Url::parse("https://example.com/").expect("a URL"),
            status: 200,
            kind: BodyKind::Html,
            title: Some("Example".into()),
            text: text.to_owned(),
            cut: false,
        }
    }

    #[test]
    fn a_short_page_is_said_whole() {
        assert_eq!(
            page_text(&fetched("Hello"), 0, 100),
            "URL: https://example.com/\nTitle: Example\nRead as: HTML, as Markdown\n\nHello"
        );
    }

    #[test]
    fn a_long_page_is_paged_by_characters() {
        let text: String = (0..100).map(|line| format!("line {line:02} ±\n")).collect();
        let total = text.chars().count();
        let first = page_text(&fetched(&text), 0, 95);
        assert!(first.contains("line 00 ±\nline 01"), "{first}");
        let footer = first.lines().last().expect("a footer");
        assert_eq!(
            footer,
            format!("[characters 0–90 of {total}; call web_fetch again with offset 90 for more]"),
            "a part ends at a line's end"
        );
        let second = page_text(&fetched(&text), 90, 95);
        assert!(second.contains("\n\nline 09 ±\n"), "{second}");
        let last = page_text(&fetched(&text), total - 11, 100);
        assert!(last.ends_with(&format!("line 99 ±\n\n[characters {}–{total} of {total}]", total - 11)), "{last}");
        assert!(page_text(&fetched(&text), total + 5, 100).ends_with(&format!("past the end: the page has {total} characters]")));
    }

    #[test]
    fn a_page_without_lines_is_cut_where_its_window_ends() {
        let text = "é".repeat(50);
        assert_eq!(window_of(&text, 10, 20), ("é".repeat(20).as_str(), 30));
        assert_eq!(window_of(&text, 45, 20), ("é".repeat(5).as_str(), 50));
    }

    #[test]
    fn a_failed_page_says_its_status() {
        let mut missing = fetched("Not here");
        missing.status = 404;
        missing.cut = true;
        let said = page_text(&missing, 0, 100);
        assert!(said.contains("Status: 404\n") && said.contains("only its beginning was read"), "{said}");
    }

    /// A server on loopback answering as the tests need.
    async fn server() -> String {
        use axum::http::{StatusCode, header};
        use axum::response::{IntoResponse, Redirect};
        use axum::routing::get;
        let page = "<html><head><title>Here</title></head><body><main><article><h1>Arrived</h1>\
            <p>This is the page the redirects lead to, with enough words in it to be an article.</p></article></main></body></html>";
        let app = axum::Router::new()
            .route("/page", get(move || async move { ([(header::CONTENT_TYPE, "text/html; charset=utf-8")], page) }))
            .route(
                "/hop/{n}",
                get(|axum::extract::Path(n): axum::extract::Path<u32>| async move {
                    if n == 0 { Redirect::to("/page") } else { Redirect::temporary(&format!("/hop/{}", n - 1)) }
                }),
            )
            .route("/to-file", get(|| async { Redirect::to("file:///etc/passwd") }))
            .route("/nowhere", get(|| async { StatusCode::FOUND }))
            .route("/image", get(|| async { ([(header::CONTENT_TYPE, "image/png")], vec![0x89_u8, b'P', b'N', b'G', 0]) }))
            .route("/json", get(|| async { axum::Json(serde_json::json!({"answer": 42})) }))
            .route("/huge", get(|| async { ([(header::CONTENT_TYPE, "text/plain")], "x".repeat(MOST_BYTES + 4096)) }))
            .route(
                "/slow",
                get(|| async {
                    tokio::time::sleep(Duration::from_secs(30)).await;
                    "late"
                }),
            )
            .route("/missing", get(|| async { (StatusCode::NOT_FOUND, "no such page").into_response() }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let base = format!("http://{}", listener.local_addr().expect("address"));
        tokio::spawn(async move { axum::serve(listener, app).await });
        base
    }

    fn here() -> Network {
        Network { proxies: Proxies::default(), addresses: Addresses::AlsoLoopback }
    }

    async fn get(network: &Network, url: String) -> Result<Fetched, FetchError> {
        fetch(network, &Fetch { url, timeout: Duration::from_secs(5) }).await
    }

    #[tokio::test]
    async fn redirects_are_followed_hop_by_hop_up_to_ten() {
        let base = server().await;
        let arrived = get(&here(), format!("{base}/hop/9")).await.expect("fetched");
        assert_eq!(arrived.url.path(), "/page");
        assert_eq!((arrived.kind, arrived.title.as_deref()), (BodyKind::Html, Some("Here")));
        assert!(arrived.text.contains("Arrived"), "{}", arrived.text);
        assert_eq!(get(&here(), format!("{base}/hop/10")).await, Err(FetchError::Redirects));
        assert_eq!(get(&here(), format!("{base}/to-file")).await, Err(FetchError::Scheme("file".into())));
        assert_eq!(get(&here(), format!("{base}/nowhere")).await, Err(FetchError::NowhereToGo));
    }

    #[tokio::test]
    async fn only_text_is_fetched_and_only_so_much_of_it() {
        let base = server().await;
        assert_eq!(get(&here(), format!("{base}/image")).await, Err(FetchError::NotText("image/png".into())));
        let json = get(&here(), format!("{base}/json")).await.expect("fetched");
        assert_eq!((json.kind, json.text.as_str()), (BodyKind::Text, r#"{"answer":42}"#));
        let huge = get(&here(), format!("{base}/huge")).await.expect("fetched");
        assert!(huge.cut && huge.text.len() == MOST_BYTES);
        let missing = get(&here(), format!("{base}/missing")).await.expect("fetched");
        assert!(!missing.succeeded() && missing.text == "no such page");
    }

    #[tokio::test]
    async fn a_fetch_ends_at_its_timeout() {
        let base = server().await;
        let slow = fetch(&here(), &Fetch { url: format!("{base}/slow"), timeout: Duration::from_secs(1) }).await;
        assert_eq!(slow, Err(FetchError::Timeout(1)));
    }

    #[tokio::test]
    async fn this_machine_and_private_networks_are_refused() {
        let base = server().await;
        let global = Network { proxies: Proxies::default(), addresses: Addresses::Global };
        assert!(matches!(get(&global, format!("{base}/page")).await, Err(FetchError::Refused { why: "this machine", .. })));
        assert!(matches!(get(&global, "http://localhost:9/".into()).await, Err(FetchError::Refused { .. })));
        assert!(matches!(get(&global, "http://10.0.0.1/".into()).await, Err(FetchError::Refused { .. })));
        assert!(matches!(get(&global, "http://[::ffff:192.168.0.1]/".into()).await, Err(FetchError::Refused { .. })));
        assert!(matches!(get(&global, "http://169.254.169.254/latest/meta-data/".into()).await, Err(FetchError::Refused { .. })));
    }

    #[tokio::test]
    async fn a_redirect_to_a_private_network_is_refused_too() {
        let app = axum::Router::new()
            .route("/", axum::routing::get(|| async { axum::response::Redirect::to("http://10.1.2.3/admin") }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let base = format!("http://{}", listener.local_addr().expect("address"));
        tokio::spawn(async move { axum::serve(listener, app).await });
        let refused = get(&here(), format!("{base}/")).await;
        assert_eq!(refused, Err(FetchError::Refused { host: "10.1.2.3".into(), why: "a private or reserved address" }));
    }

    /// Fetches a page for real: `cargo test -p silt-local live_fetch -- --ignored --nocapture`.
    #[tokio::test]
    #[ignore = "reaches the internet"]
    async fn live_fetch() {
        let request = Fetch { url: "https://adventofcode.com/2026/day/1".into(), timeout: DEFAULT_TIMEOUT };
        let fetched = fetch(&Network::from_env(), &request).await.expect("fetched");
        println!("{} characters; status {}; title {:?}", fetched.text.chars().count(), fetched.status, fetched.title);
        println!("{}", page_text(&fetched, 0, 16_000));
    }
}
