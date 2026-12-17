//! `web_search`: a query sent to the session's provider, and its results
//! as titles, URLs and snippets. Reading each provider's answer is kept
//! apart from asking it, so the answers are tested from fixtures.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::SearchProvider;

pub const DEFAULT_COUNT: usize = 8;
pub const MOST_COUNT: usize = 20;
const TIMEOUT: Duration = Duration::from_secs(20);
/// How long a provider that refused or limited a search is left alone,
/// when it doesn't say.
const COOLDOWN: Duration = Duration::from_secs(60);
const MOST_COOLDOWN: Duration = Duration::from_secs(600);
const AGENT: &str = concat!("Mozilla/5.0 (compatible; silt-local/", env!("CARGO_PKG_VERSION"), ")");
const DUCKDUCKGO: &str = "https://lite.duckduckgo.com/lite/";
const BRAVE: &str = "https://api.search.brave.com/res/v1/web/search";
const TAVILY: &str = "https://api.tavily.com/search";
const ELSEWHERE: &str = "set a SearXNG instance or a search API in Settings › Local models";

/// A result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hit {
    pub title: String,
    pub url: String,
    pub snippet: String,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SearchError {
    #[error("DuckDuckGo refused the search, as it sometimes does with automated searches; {ELSEWHERE}")]
    Refused,
    #[error("{provider} refused or limited the last search; it can be asked again in {seconds} seconds")]
    Cooling { provider: &'static str, seconds: u64 },
    #[error("{0} refused its key; check it in Settings › Local models")]
    Key(&'static str),
    #[error("the SearXNG instance doesn't answer in JSON; turn on `json` in its settings' `search.formats`")]
    JsonOff,
    #[error("{provider} answered {status}")]
    Status { provider: &'static str, status: u16 },
    #[error("{provider}'s answer couldn't be read")]
    Unreadable { provider: &'static str },
    #[error("couldn't reach {provider}: {why}")]
    Failed { provider: &'static str, why: String },
}

/// Text from a snippet of HTML, as its entities and tags make it read.
fn plain(html: &str) -> String {
    let text = if html.contains(['<', '&']) { dom_query::Document::fragment(html).text().to_string() } else { html.to_owned() };
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn hit(title: &str, url: &str, snippet: &str) -> Option<Hit> {
    let url = url.trim();
    (url.starts_with("http://") || url.starts_with("https://")).then(|| Hit {
        title: plain(title),
        url: url.to_owned(),
        snippet: plain(snippet),
    })
}

fn results_of(answer: &Value, list: &str, snippet: &str) -> Option<Vec<Hit>> {
    let list = list.split('.').try_fold(answer, |value, key| value.get(key))?.as_array()?;
    Some(
        list.iter()
            .filter_map(|result| {
                hit(
                    result["title"].as_str().unwrap_or_default(),
                    result["url"].as_str()?,
                    result[snippet].as_str().unwrap_or_default(),
                )
            })
            .collect(),
    )
}

fn searxng_results(answer: &Value) -> Option<Vec<Hit>> {
    results_of(answer, "results", "content")
}

fn brave_results(answer: &Value) -> Option<Vec<Hit>> {
    // An answer with no web results leaves `web` out.
    if answer.get("web").is_none() && answer["type"] == "search" {
        return Some(Vec::new());
    }
    results_of(answer, "web.results", "description")
}

fn tavily_results(answer: &Value) -> Option<Vec<Hit>> {
    results_of(answer, "results", "content")
}

/// A DuckDuckGo results page, read.
#[derive(Debug, Clone, PartialEq, Eq)]
enum DuckDuckGo {
    /// Its bot check, instead of results.
    Refused,
    Results(Vec<Hit>),
}

/// Where a result's link goes: DuckDuckGo sometimes sends it through a
/// redirect of its own, and its ads through another.
fn duckduckgo_target(href: &str) -> Option<String> {
    let absolute = if href.starts_with("//") { format!("https:{href}") } else { href.to_owned() };
    let url = url::Url::parse(&absolute).ok()?;
    if url.host_str().is_some_and(|host| host == "duckduckgo.com" || host.ends_with(".duckduckgo.com")) {
        if url.path() == "/y.js" {
            return None;
        }
        return url.query_pairs().find(|(name, _)| name == "uddg").map(|(_, target)| target.into_owned());
    }
    Some(absolute)
}

fn duckduckgo_page(status: u16, html: &str) -> DuckDuckGo {
    const BOT_CHECK: [&str; 4] = ["anomaly-modal", "anomaly.js", "bots use DuckDuckGo too", "challenge-form"];
    if matches!(status, 202 | 403 | 418 | 429) || BOT_CHECK.iter().any(|marker| html.contains(marker)) {
        return DuckDuckGo::Refused;
    }
    let document = dom_query::Document::from(html);
    let mut hits: Vec<Hit> = Vec::new();
    let mut taking = false;
    for node in document.select("a.result-link, td.result-snippet").nodes() {
        if node.has_class("result-snippet") {
            if taking && let Some(last) = hits.last_mut() {
                last.snippet = plain(&node.text());
            }
            continue;
        }
        let sponsored = node.ancestors(None).iter().any(|ancestor| ancestor.has_class("result-sponsored"));
        let target = node.attr("href").and_then(|href| duckduckgo_target(&href)).filter(|_| !sponsored);
        taking = match target.and_then(|url| hit(&node.text(), &url, "")) {
            Some(found) => {
                hits.push(found);
                true
            }
            None => false,
        };
    }
    DuckDuckGo::Results(hits)
}

/// How long to leave a provider alone after it answered `status`, by its
/// `Retry-After` when it gives one in seconds.
fn cooldown(status: u16, retry_after: Option<&str>) -> Option<Duration> {
    matches!(status, 202 | 403 | 429 | 503).then(|| {
        retry_after
            .and_then(|seconds| seconds.trim().parse().ok())
            .map_or(COOLDOWN, Duration::from_secs)
            .clamp(Duration::from_secs(1), MOST_COOLDOWN)
    })
}

static COOLING: Mutex<Vec<(&'static str, Instant)>> = Mutex::new(Vec::new());

/// When DuckDuckGo was last asked: its searches go one at a time, this far
/// apart.
static DUCKDUCKGO_PACE: tokio::sync::Mutex<Option<Instant>> = tokio::sync::Mutex::const_new(None);
const DUCKDUCKGO_SPACING: Duration = Duration::from_secs(2);

fn cooling(provider: &'static str) -> Result<(), SearchError> {
    let mut cooling = COOLING.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    cooling.retain(|(_, until)| *until > Instant::now());
    match cooling.iter().find(|(name, _)| *name == provider) {
        Some((_, until)) => {
            Err(SearchError::Cooling { provider, seconds: until.saturating_duration_since(Instant::now()).as_secs().max(1) })
        }
        None => Ok(()),
    }
}

fn cool(provider: &'static str, rest: Duration) {
    let mut cooling = COOLING.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    cooling.retain(|(name, _)| *name != provider);
    cooling.push((provider, Instant::now() + rest));
}

/// What the model is told of the results.
pub fn said(provider: &SearchProvider, query: &str, hits: &[Hit]) -> String {
    if hits.is_empty() {
        let mut said = format!("No results for “{query}” from {}.", provider.name());
        if *provider == SearchProvider::DuckDuckGo {
            said.push_str(&format!(
                " If a common search finds nothing, DuckDuckGo may be refusing searches from here; {ELSEWHERE}."
            ));
        }
        return said;
    }
    let mut said = format!("Results for “{query}” from {}:", provider.name());
    for (number, hit) in hits.iter().enumerate() {
        said.push_str(&format!("\n\n{}. {}\n   {}", number + 1, hit.title, hit.url));
        if !hit.snippet.is_empty() {
            said.push_str(&format!("\n   {}", hit.snippet));
        }
    }
    said
}

/// Asks `provider` for up to `count` results for `query`.
pub async fn search(provider: &SearchProvider, query: &str, count: usize) -> Result<Vec<Hit>, SearchError> {
    let name = provider.name();
    // DuckDuckGo, left alone after refusing, still says what to do instead.
    cooling(name).map_err(|cooling| if *provider == SearchProvider::DuckDuckGo { SearchError::Refused } else { cooling })?;
    let count = count.clamp(1, MOST_COUNT);
    let failed = |error: reqwest::Error| SearchError::Failed { provider: name, why: error.without_url().to_string() };
    // The environment's proxy, if any, carries searches too; its NO_PROXY lets a SearXNG on this machine be reached.
    let client = reqwest::Client::builder().user_agent(AGENT).timeout(TIMEOUT).build().map_err(failed)?;
    let mut hits = match provider {
        SearchProvider::DuckDuckGo => duckduckgo(&client, query).await?,
        SearchProvider::SearXng { url } => {
            let base = url.trim_end_matches('/');
            let endpoint = if base.ends_with("/search") { base.to_owned() } else { format!("{base}/search") };
            let request = client.get(endpoint).query(&[("q", query), ("format", "json")]);
            let answer = answered(name, request.send().await.map_err(failed)?, SearchError::JsonOff).await?;
            searxng_results(&answer).ok_or(SearchError::Unreadable { provider: name })?
        }
        SearchProvider::Brave { key } => {
            let request = client
                .get(BRAVE)
                .query(&[("q", query), ("count", &count.to_string())])
                .header("Accept", "application/json")
                .header("X-Subscription-Token", key.expose());
            let answer = answered(name, request.send().await.map_err(failed)?, SearchError::Key(name)).await?;
            brave_results(&answer).ok_or(SearchError::Unreadable { provider: name })?
        }
        SearchProvider::Tavily { key } => {
            let request = client
                .post(TAVILY)
                .bearer_auth(key.expose())
                .json(&json!({"query": query, "max_results": count, "search_depth": "basic"}));
            let answer = answered(name, request.send().await.map_err(failed)?, SearchError::Key(name)).await?;
            tavily_results(&answer).ok_or(SearchError::Unreadable { provider: name })?
        }
    };
    hits.truncate(count);
    Ok(hits)
}

/// A JSON API's answer, or why there isn't one: `refused` for 401 and 403.
async fn answered(provider: &'static str, response: reqwest::Response, refused: SearchError) -> Result<Value, SearchError> {
    let status = response.status().as_u16();
    let retry_after = response.headers().get("retry-after").and_then(|value| value.to_str().ok()).map(str::to_owned);
    if matches!(status, 401 | 403) {
        return Err(refused);
    }
    if let Some(rest) = cooldown(status, retry_after.as_deref()) {
        cool(provider, rest);
        return Err(SearchError::Status { provider, status });
    }
    if !response.status().is_success() {
        return Err(SearchError::Status { provider, status });
    }
    response.json().await.map_err(|_| SearchError::Unreadable { provider })
}

/// One page of DuckDuckGo's results, about ten: asking for its next page
/// straight after gets its bot check.
async fn duckduckgo(client: &reqwest::Client, query: &str) -> Result<Vec<Hit>, SearchError> {
    let provider = SearchProvider::DuckDuckGo.name();
    // A model asks several searches at once; a burst of them is what trips DuckDuckGo's bot check.
    let mut last = DUCKDUCKGO_PACE.lock().await;
    if let Some(wait) = last.map(|last| DUCKDUCKGO_SPACING.saturating_sub(last.elapsed())) {
        tokio::time::sleep(wait).await;
    }
    *last = Some(Instant::now());
    cooling(provider).map_err(|_| SearchError::Refused)?;
    let response = client
        .post(DUCKDUCKGO)
        .form(&[("q", query), ("kl", "wt-wt")])
        .send()
        .await
        .map_err(|error| SearchError::Failed { provider, why: error.without_url().to_string() })?;
    let status = response.status().as_u16();
    let retry_after = response.headers().get("retry-after").and_then(|value| value.to_str().ok()).map(str::to_owned);
    let html = response.text().await.map_err(|_| SearchError::Unreadable { provider })?;
    match duckduckgo_page(status, &html) {
        DuckDuckGo::Refused => {
            cool(provider, cooldown(429, retry_after.as_deref()).unwrap_or(COOLDOWN));
            Err(SearchError::Refused)
        }
        DuckDuckGo::Results(hits) if hits.is_empty() && !(200..300).contains(&status) => {
            Err(SearchError::Status { provider, status })
        }
        DuckDuckGo::Results(hits) => Ok(hits),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::web::ApiKey;

    const LITE: &str = include_str!("fixtures/duckduckgo-lite.html");
    const BOT_CHECK: &str = include_str!("fixtures/duckduckgo-anomaly.html");

    #[test]
    fn duckduckgos_page_is_read_in_order() {
        let DuckDuckGo::Results(hits) = duckduckgo_page(200, LITE) else {
            panic!("a results page");
        };
        assert_eq!(hits.len(), 10);
        assert_eq!(hits[0].title, "Advent of Code 2026");
        assert_eq!(hits[0].url, "https://adventofcode.com/");
        assert_eq!(hits[2].url, "https://en.wikipedia.org/wiki/Advent_of_Code");
        assert!(hits[2].snippet.starts_with("Advent of Code is an annual set of Christmas -themed"), "{}", hits[2].snippet);
        assert!(hits.iter().all(|hit| !hit.snippet.contains('<') && !hit.title.is_empty()));
    }

    #[test]
    fn duckduckgos_ads_and_redirects_are_seen_through() {
        let html = r#"<table>
            <tr class="result-sponsored"><td><a rel="nofollow" href="https://duckduckgo.com/y.js?ad=1" class='result-link'>Buy now</a></td></tr>
            <tr><td class='result-snippet'>An ad</td></tr>
            <tr><td><a href="//duckduckgo.com/l/?uddg=https%3A%2F%2Fexample.com%2Fa%3Fb%3Dc&amp;rut=x" class='result-link'>Example &amp; co</a></td></tr>
            <tr><td class='result-snippet'>The <b>example</b>
                 site</td></tr>
            </table>"#;
        assert_eq!(
            duckduckgo_page(200, html),
            DuckDuckGo::Results(vec![Hit {
                title: "Example & co".into(),
                url: "https://example.com/a?b=c".into(),
                snippet: "The example site".into()
            }])
        );
    }

    #[test]
    fn duckduckgos_bot_check_is_told_apart_from_no_results() {
        assert_eq!(duckduckgo_page(202, BOT_CHECK), DuckDuckGo::Refused);
        assert_eq!(duckduckgo_page(200, BOT_CHECK), DuckDuckGo::Refused, "known by its page, whatever its status");
        assert_eq!(duckduckgo_page(202, "<html></html>"), DuckDuckGo::Refused);
        assert_eq!(duckduckgo_page(200, "<html><body>No results.</body></html>"), DuckDuckGo::Results(Vec::new()));
        let empty = said(&SearchProvider::DuckDuckGo, "zzz", &[]);
        assert!(empty.contains("No results") && empty.contains("Settings › Local models"), "{empty}");
        assert!(SearchError::Refused.to_string().contains("set a SearXNG instance or a search API in Settings › Local models"));
    }

    #[test]
    fn searxngs_answer_is_read() {
        let answer = serde_json::json!({"query": "rust", "results": [
            {"url": "https://www.rust-lang.org/", "title": "Rust Programming Language", "content": "A language empowering everyone", "engine": "duckduckgo"},
            {"url": "javascript:alert(1)", "title": "Bad", "content": ""},
            {"url": "https://doc.rust-lang.org/book/", "title": "The Book"}
        ]});
        let hits = searxng_results(&answer).expect("results");
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].snippet, "A language empowering everyone");
        assert_eq!(
            hits[1],
            Hit { title: "The Book".into(), url: "https://doc.rust-lang.org/book/".into(), snippet: String::new() }
        );
        assert_eq!(searxng_results(&serde_json::json!({"error": "x"})), None);
    }

    #[test]
    fn braves_answer_is_read() {
        let answer = serde_json::json!({"type": "search", "query": {"original": "rust"}, "web": {"type": "search", "results": [
            {"title": "Rust Programming <strong>Language</strong>", "url": "https://www.rust-lang.org/",
             "description": "<strong>Rust</strong> is fast &amp; reliable", "language": "en"}
        ]}});
        assert_eq!(
            brave_results(&answer),
            Some(vec![Hit {
                title: "Rust Programming Language".into(),
                url: "https://www.rust-lang.org/".into(),
                snippet: "Rust is fast & reliable".into()
            }])
        );
        assert_eq!(brave_results(&serde_json::json!({"type": "search", "query": {}})), Some(Vec::new()));
    }

    #[test]
    fn tavilys_answer_is_read() {
        let answer = serde_json::json!({"query": "rust", "answer": null, "response_time": 0.9, "results": [
            {"title": "Rust", "url": "https://www.rust-lang.org/", "content": "Rust is a language.", "score": 0.98}
        ]});
        assert_eq!(
            tavily_results(&answer),
            Some(vec![Hit {
                title: "Rust".into(),
                url: "https://www.rust-lang.org/".into(),
                snippet: "Rust is a language.".into()
            }])
        );
    }

    #[test]
    fn results_are_said_with_their_urls() {
        let hits = [
            Hit { title: "One".into(), url: "https://one.example/".into(), snippet: "First".into() },
            Hit { title: "Two".into(), url: "https://two.example/".into(), snippet: String::new() },
        ];
        let provider = SearchProvider::Brave { key: ApiKey::new("secret") };
        assert_eq!(
            said(&provider, "q", &hits),
            "Results for “q” from Brave Search:\n\n1. One\n   https://one.example/\n   First\n\n2. Two\n   https://two.example/"
        );
    }

    #[test]
    fn a_provider_that_limits_is_left_alone_a_while() {
        assert_eq!(cooldown(429, Some("120")), Some(Duration::from_secs(120)));
        assert_eq!(cooldown(429, Some("Wed, 21 Oct 2026 07:28:00 GMT")), Some(COOLDOWN));
        assert_eq!(cooldown(503, None), Some(COOLDOWN));
        assert_eq!(cooldown(429, Some("99999")), Some(MOST_COOLDOWN));
        assert_eq!(cooldown(500, None), None);
        assert_eq!(cooldown(200, Some("5")), None);
        cool("Test provider", Duration::from_secs(30));
        assert!(matches!(cooling("Test provider"), Err(SearchError::Cooling { seconds: 29 | 30, .. })));
        assert_eq!(cooling("Another provider"), Ok(()));
    }

    #[tokio::test]
    async fn a_searxng_instance_is_asked_for_json() {
        use axum::extract::Query;
        use std::collections::HashMap;
        let app = axum::Router::new()
            .route(
                "/search",
                axum::routing::get(|Query(asked): Query<HashMap<String, String>>| async move {
                    if asked.get("format").map(String::as_str) != Some("json") {
                        return Err(axum::http::StatusCode::FORBIDDEN);
                    }
                    let q = asked.get("q").cloned().unwrap_or_default();
                    Ok(axum::Json(
                        serde_json::json!({"results": [{"title": q, "url": "https://found.example/", "content": "c"}]}),
                    ))
                }),
            )
            .route("/off/search", axum::routing::get(|| async { axum::http::StatusCode::FORBIDDEN }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let base = format!("http://{}", listener.local_addr().expect("address"));
        tokio::spawn(async move { axum::serve(listener, app).await });
        let provider = SearchProvider::SearXng { url: format!("{base}/") };
        let hits = search(&provider, "silt", 5).await.expect("results");
        assert_eq!(hits, vec![Hit { title: "silt".into(), url: "https://found.example/".into(), snippet: "c".into() }]);
        let off = SearchProvider::SearXng { url: format!("{base}/off") };
        assert_eq!(search(&off, "silt", 5).await, Err(SearchError::JsonOff));
    }

    /// Searches DuckDuckGo for real: `cargo test -p silt-local live_search -- --ignored --nocapture`.
    #[tokio::test]
    #[ignore = "reaches the internet"]
    async fn live_search() {
        let hits = search(&SearchProvider::DuckDuckGo, "advent of code 2026", DEFAULT_COUNT).await.expect("results");
        println!("{}", said(&SearchProvider::DuckDuckGo, "advent of code 2026", &hits));
        assert!(!hits.is_empty());
    }
}
