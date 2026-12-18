//! `local`'s web tools: `web_search`, through the provider the daemon set
//! for the run, and `web_fetch`, a page as text sized to the model.
//!
//! The daemon sets search in `SILT_LOCAL_WEB_SEARCH`, as JSON:
//!
//! ```json
//! {"provider": "duckduckgo"}
//! {"provider": "searxng", "url": "https://searx.example"}
//! {"provider": "brave", "key": "…"}
//! {"provider": "tavily", "key": "…"}
//! {"provider": "off"}
//! ```
//!
//! Unset means DuckDuckGo; `off`, as in a Local only workspace or with
//! search turned off, means `web_search` isn't offered. A value that can't
//! be read is taken as `off`, so a mistake never turns search on.

mod address;
mod fetch;
mod markdown;
mod search;

use serde_json::{Value, json};

pub use fetch::{DEFAULT_TIMEOUT, Fetch, MOST_TIMEOUT, Network, checked_url, fetch, page_text};
pub use search::{DEFAULT_COUNT, MOST_COUNT, said, search};

/// A search API's key, which is never shown: not to the model, nor in a
/// tool's title, nor in its errors.
#[derive(Clone, PartialEq, Eq)]
pub struct ApiKey(String);

impl ApiKey {
    pub fn new(key: impl Into<String>) -> Self {
        Self(key.into())
    }

    fn expose(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for ApiKey {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("ApiKey(…)")
    }
}

/// Where `web_search` sends a query.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SearchProvider {
    /// DuckDuckGo's page without scripts: no key, but it may refuse.
    DuckDuckGo,
    /// A SearXNG instance whose JSON format is turned on.
    SearXng {
        url: String,
    },
    Brave {
        key: ApiKey,
    },
    Tavily {
        key: ApiKey,
    },
}

impl SearchProvider {
    pub fn name(&self) -> &'static str {
        match self {
            Self::DuckDuckGo => "DuckDuckGo",
            Self::SearXng { .. } => "SearXNG",
            Self::Brave { .. } => "Brave Search",
            Self::Tavily { .. } => "Tavily",
        }
    }

    fn from_json(value: &Value) -> Option<Self> {
        let text = |name: &str| value[name].as_str().map(str::trim).filter(|text| !text.is_empty()).map(str::to_owned);
        match value["provider"].as_str()? {
            "duckduckgo" => Some(Self::DuckDuckGo),
            "searxng" => Some(Self::SearXng { url: text("url")? }),
            "brave" => Some(Self::Brave { key: ApiKey::new(text("key")?) }),
            "tavily" => Some(Self::Tavily { key: ApiKey::new(text("key")?) }),
            _ => None,
        }
    }

    fn to_json(&self) -> Value {
        match self {
            Self::DuckDuckGo => json!({"provider": "duckduckgo"}),
            Self::SearXng { url } => json!({"provider": "searxng", "url": url}),
            Self::Brave { key } => json!({"provider": "brave", "key": key.expose()}),
            Self::Tavily { key } => json!({"provider": "tavily", "key": key.expose()}),
        }
    }
}

/// Where the daemon sets search for a run, as the module's documentation
/// shows.
pub const SEARCH_VARIABLE: &str = "SILT_LOCAL_WEB_SEARCH";

/// The web tools a run has.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebTools {
    /// `None` leaves `web_search` out.
    pub search: Option<SearchProvider>,
}

impl Default for WebTools {
    fn default() -> Self {
        Self { search: Some(SearchProvider::DuckDuckGo) }
    }
}

impl WebTools {
    pub fn from_env() -> Self {
        Self::from_setting(std::env::var(SEARCH_VARIABLE).ok().as_deref())
    }

    /// The tools `SEARCH_VARIABLE`'s value, if it has one, sets.
    pub fn from_setting(setting: Option<&str>) -> Self {
        let Some(setting) = setting else {
            return Self::default();
        };
        let search = serde_json::from_str::<Value>(setting).ok().and_then(|value| SearchProvider::from_json(&value));
        Self { search }
    }

    /// The value of `SEARCH_VARIABLE` that sets these tools, for the daemon.
    pub fn setting(&self) -> String {
        self.search.as_ref().map_or_else(|| json!({"provider": "off"}), SearchProvider::to_json).to_string()
    }
}

/// The web tools as a turn runs them: the run's setting, and how much
/// of a page fits its model.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Web {
    pub tools: WebTools,
    /// Characters of a page `web_fetch` answers with at once.
    pub window: usize,
}

const MOST_WINDOW: usize = 16_000;
const LEAST_WINDOW: usize = 4_000;

impl Web {
    /// A page takes about a quarter of a `context`-token model's context, at
    /// some four characters a token; a context that isn't known gets the most.
    pub fn new(tools: WebTools, context: u64) -> Self {
        let window = match usize::try_from(context) {
            Ok(0) | Err(_) => MOST_WINDOW,
            Ok(context) => context.clamp(LEAST_WINDOW, MOST_WINDOW),
        };
        Self { tools, window }
    }
}

/// The first of `names` the model gave as text: small models often name an
/// argument their own way.
pub fn text_arg<'a>(input: &'a Value, names: &[&str]) -> Option<&'a str> {
    names.iter().find_map(|name| input[*name].as_str().map(str::trim).filter(|text| !text.is_empty()))
}

/// The first of `names` the model gave as a whole number, written as one or
/// as text.
pub fn number_arg(input: &Value, names: &[&str]) -> Option<u64> {
    names.iter().find_map(|name| match &input[*name] {
        Value::Number(number) => number.as_u64().or_else(|| number.as_f64().filter(|n| *n >= 0.0).map(|n| n as u64)),
        Value::String(text) => text.trim().parse().ok(),
        _ => None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_is_duckduckgo_unless_the_daemon_says_otherwise() {
        let set = |setting: &str| WebTools::from_setting(Some(setting)).search;
        assert_eq!(WebTools::from_setting(None).search, Some(SearchProvider::DuckDuckGo));
        assert_eq!(set(r#"{"provider":"duckduckgo"}"#), Some(SearchProvider::DuckDuckGo));
        assert_eq!(set(r#"{"provider":"off"}"#), None);
        assert_eq!(
            set(r#"{"provider":"searxng","url":"https://searx.example"}"#),
            Some(SearchProvider::SearXng { url: "https://searx.example".into() })
        );
        assert_eq!(set(r#"{"provider":"brave","key":"k1"}"#), Some(SearchProvider::Brave { key: ApiKey::new("k1") }));
        assert_eq!(set(r#"{"provider":"tavily","key":"k2"}"#), Some(SearchProvider::Tavily { key: ApiKey::new("k2") }));
    }

    #[test]
    fn a_setting_that_cant_be_read_turns_search_off() {
        for setting in
            ["", "duckduckgo", r#"{"provider":"bing"}"#, r#"{"provider":"brave"}"#, r#"{"provider":"searxng","url":""}"#, "true"]
        {
            assert_eq!(WebTools::from_setting(Some(setting)).search, None, "{setting}");
        }
    }

    #[test]
    fn the_daemons_setting_reads_back_as_it_was() {
        for search in [
            None,
            Some(SearchProvider::DuckDuckGo),
            Some(SearchProvider::SearXng { url: "http://127.0.0.1:8888".into() }),
            Some(SearchProvider::Brave { key: ApiKey::new("b") }),
            Some(SearchProvider::Tavily { key: ApiKey::new("t") }),
        ] {
            let tools = WebTools { search };
            assert_eq!(WebTools::from_setting(Some(&tools.setting())), tools);
        }
        assert_eq!(WebTools { search: None }.setting(), r#"{"provider":"off"}"#);
    }

    #[test]
    fn keys_never_show() {
        let provider = SearchProvider::Brave { key: ApiKey::new("secret-key") };
        assert!(!format!("{provider:?}").contains("secret"));
    }

    #[test]
    fn a_page_fits_its_model() {
        assert_eq!(Web::new(WebTools::default(), 0).window, 16_000);
        assert_eq!(Web::new(WebTools::default(), 2_048).window, 4_000);
        assert_eq!(Web::new(WebTools::default(), 8_192).window, 8_192);
        assert_eq!(Web::new(WebTools::default(), 262_144).window, 16_000);
    }

    #[test]
    fn arguments_are_taken_as_small_models_give_them() {
        let input = json!({"q": " rust ", "count": "5", "offset": 1200.0, "limit": -1});
        assert_eq!(text_arg(&input, &["query", "q"]), Some("rust"));
        assert_eq!(text_arg(&input, &["query"]), None);
        assert_eq!(number_arg(&input, &["count"]), Some(5));
        assert_eq!(number_arg(&input, &["offset"]), Some(1200));
        assert_eq!(number_arg(&input, &["limit"]), None);
        assert_eq!(number_arg(&input, &["missing", "count"]), Some(5));
    }
}
