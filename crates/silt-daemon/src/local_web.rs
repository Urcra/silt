//! What Silt's own agent, `local`, searches the web with (ADR 0229): this
//! machine's choice in `local-web.json`, search APIs' keys in the keyring,
//! and the variable a run of `local` gets it in. A Local only workspace's
//! runs search nowhere, since a query would leave the machine.

use std::collections::BTreeMap;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::core::CoreError;
use crate::protocol::{KeptKey, LocalWebSettings, LocalWebSettingsView, WebSearch};

const FILE: &str = "local-web.json";
/// The variable `local` reads its search provider from.
pub(crate) const VARIABLE: &str = "SILT_LOCAL_WEB_SEARCH";

#[derive(Debug, Default, Serialize, Deserialize)]
struct Stored {
    #[serde(flatten)]
    settings: LocalWebSettings,
    /// What's known of each key kept, by provider, never the key itself.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    keys: BTreeMap<String, KeptKey>,
}

fn stored(data_dir: &Path) -> Stored {
    std::fs::read(data_dir.join(FILE)).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or_default()
}

fn save(data_dir: &Path, stored: &Stored) -> Result<(), CoreError> {
    let json = serde_json::to_vec_pretty(stored).map_err(|error| CoreError::Invalid(error.to_string()))?;
    crate::design::write_atomically(&data_dir.join(FILE), &json)
}

fn keyring_name(provider: WebSearch) -> Option<String> {
    provider.needs_key().then(|| format!("local-web:{}", provider.id()))
}

pub(crate) fn view(data_dir: &Path) -> LocalWebSettingsView {
    let stored = stored(data_dir);
    LocalWebSettingsView { settings: stored.settings, keys: stored.keys }
}

pub(crate) fn set_settings(data_dir: &Path, settings: LocalWebSettings) -> Result<(), CoreError> {
    if let Some(url) = &settings.searxng_url {
        let parsed = reqwest::Url::parse(url).map_err(|_| CoreError::Invalid(format!("{url} isn't an address")))?;
        if !matches!(parsed.scheme(), "http" | "https") {
            return Err(CoreError::Invalid("a SearXNG address starts with http:// or https://".into()));
        }
    }
    if settings.search == WebSearch::Searxng && settings.searxng_url.is_none() {
        return Err(CoreError::Invalid("SearXNG needs its instance's address".into()));
    }
    let mut all = stored(data_dir);
    all.settings = settings;
    save(data_dir, &all)
}

/// Keeps `provider`'s key in the keyring, or forgets it.
pub(crate) fn set_key(data_dir: &Path, provider: WebSearch, key: Option<&str>) -> Result<&'static str, CoreError> {
    let name = keyring_name(provider).ok_or_else(|| CoreError::Invalid(format!("{} takes no key", provider.id())))?;
    silt_os::set_secret(&name, key).map_err(CoreError::Invalid)?;
    let mut all = stored(data_dir);
    match key {
        Some(key) => {
            let tail: String = key.chars().rev().take(4).collect::<Vec<_>>().into_iter().rev().collect();
            let checked = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |since| since.as_secs());
            all.keys.insert(provider.id().to_owned(), KeptKey { tail, checked });
        }
        None => {
            all.keys.remove(provider.id());
        }
    }
    save(data_dir, &all)?;
    Ok(if key.is_some() { "key kept" } else { "key forgotten" })
}

/// What a run of `local` searches with: off in a Local only workspace, and
/// where the provider chosen needs a key the keyring doesn't give. Only a
/// provider with a key reads the keyring.
pub(crate) fn variable(data_dir: &Path, local_only: bool) -> (String, String) {
    let settings = stored(data_dir).settings;
    let value = if local_only { serde_json::json!({"provider": "off"}) } else { provider_json(&settings, read_key) };
    (VARIABLE.to_owned(), value.to_string())
}

fn read_key(provider: WebSearch) -> Option<String> {
    keyring_name(provider).and_then(|name| silt_os::secret(&name).ok().flatten())
}

fn provider_json(settings: &LocalWebSettings, key: impl Fn(WebSearch) -> Option<String>) -> serde_json::Value {
    let off = serde_json::json!({"provider": "off"});
    match settings.search {
        WebSearch::Off => off,
        WebSearch::Duckduckgo => serde_json::json!({"provider": "duckduckgo"}),
        WebSearch::Searxng => match &settings.searxng_url {
            Some(url) => serde_json::json!({"provider": "searxng", "url": url}),
            None => off,
        },
        provider @ (WebSearch::Brave | WebSearch::Tavily) => match key(provider) {
            Some(key) => serde_json::json!({"provider": provider.id(), "key": key}),
            None => off,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn duckduckgo_is_the_default_and_local_only_searches_nowhere() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(variable(dir.path(), false).1, r#"{"provider":"duckduckgo"}"#);
        assert_eq!(variable(dir.path(), true).1, r#"{"provider":"off"}"#);
    }

    #[test]
    fn a_provider_without_what_it_needs_is_off() {
        let brave = LocalWebSettings { search: WebSearch::Brave, searxng_url: None };
        assert_eq!(provider_json(&brave, |_| None)["provider"], "off");
        assert_eq!(provider_json(&brave, |_| Some("k".into()))["key"], "k");
        let dir = tempfile::tempdir().unwrap();
        let searxng = LocalWebSettings { search: WebSearch::Searxng, searxng_url: None };
        assert!(set_settings(dir.path(), searxng).is_err(), "SearXNG needs an address");
        let searxng = LocalWebSettings { search: WebSearch::Searxng, searxng_url: Some("https://search.example".into()) };
        set_settings(dir.path(), searxng).unwrap();
        assert_eq!(variable(dir.path(), false).1, r#"{"provider":"searxng","url":"https://search.example"}"#);
    }
}
