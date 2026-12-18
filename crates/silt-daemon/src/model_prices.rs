//! The model price list fetched from LiteLLM, kept in `$SILT_HOME` and
//! refreshed once it is a day old, so models newer than the bundled table
//! are priced too (ADR 0231). Settings › Network turns it off.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime};

use silt_usage::ModelPrice;
use tracing::{info, warn};

const FILE: &str = "model-prices.json";
const URL: &str = "https://raw.githubusercontent.com/BerriAI/litellm/main/model_prices_and_context_window.json";
/// Where the list is fetched from instead; empty turns fetching off, as tests do.
const URL_VAR: &str = "SILT_MODEL_PRICES_URL";
const MAX_AGE: Duration = Duration::from_secs(24 * 60 * 60);
const TIMEOUT: Duration = Duration::from_secs(30);
/// Fewer models than this is a list cut short or replaced, not LiteLLM's.
const FEWEST_MODELS: usize = 50;

static FETCHING: AtomicBool = AtomicBool::new(false);

/// The list as last fetched; empty when there's none.
pub(crate) fn kept(data_dir: &Path) -> BTreeMap<String, ModelPrice> {
    std::fs::read(data_dir.join(FILE)).ok().and_then(|json| serde_json::from_slice(&json).ok()).unwrap_or_default()
}

/// Fetches the list in the background when the kept one is a day old or
/// missing and Settings › Network allows it; one fetch at a time.
pub(crate) fn refresh_when_old(data_dir: &Path) {
    let Some(url) = url() else { return };
    if !crate::network::allowed(data_dir).model_prices || is_fresh(&data_dir.join(FILE)) {
        return;
    }
    if FETCHING.swap(true, Ordering::SeqCst) {
        return;
    }
    let data_dir = data_dir.to_owned();
    tokio::spawn(async move {
        match fetch(&url, &data_dir).await {
            Ok(models) => info!(models, "model price list fetched"),
            Err(error) => warn!(%error, "could not fetch the model price list; the one kept or bundled stays"),
        }
        FETCHING.store(false, Ordering::SeqCst);
    });
}

fn url() -> Option<String> {
    match std::env::var(URL_VAR) {
        Ok(url) if url.trim().is_empty() => None,
        Ok(url) => Some(url),
        Err(_) => Some(URL.to_owned()),
    }
}

fn is_fresh(path: &Path) -> bool {
    std::fs::metadata(path)
        .and_then(|metadata| metadata.modified())
        .is_ok_and(|modified| SystemTime::now().duration_since(modified).is_ok_and(|age| age < MAX_AGE))
}

async fn fetch(url: &str, data_dir: &Path) -> Result<usize, String> {
    let response = reqwest::Client::new()
        .get(url)
        .header("User-Agent", "silt")
        .timeout(TIMEOUT)
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(|error| error.to_string())?;
    let text = response.text().await.map_err(|error| error.to_string())?;
    let models = tokio::task::spawn_blocking(move || silt_usage::catalog::from_litellm(&text))
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error| error.to_string())?;
    if models.len() < FEWEST_MODELS {
        return Err(format!("it lists only {} models", models.len()));
    }
    let json = serde_json::to_vec(&models).map_err(|error| error.to_string())?;
    crate::design::write_atomically(&data_dir.join(FILE), &json).map_err(|error| error.to_string())?;
    Ok(models.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_list_kept_reads_back_and_a_damaged_one_reads_as_none() {
        let dir = tempfile::tempdir().expect("dir");
        assert!(kept(dir.path()).is_empty());
        let models = silt_usage::catalog::from_litellm(
            &serde_json::json!({"claude-opus-5-5": {"litellm_provider": "anthropic", "mode": "chat", "input_cost_per_token": 4e-06, "output_cost_per_token": 2e-05}})
                .to_string(),
        )
        .expect("reads");
        std::fs::write(dir.path().join(FILE), serde_json::to_vec(&models).expect("json")).expect("write");
        assert_eq!(kept(dir.path()), models);
        assert!(is_fresh(&dir.path().join(FILE)));
        std::fs::write(dir.path().join(FILE), "{\"claude").expect("damage");
        assert!(kept(dir.path()).is_empty());
    }
}
