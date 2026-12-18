//! Model prices read from LiteLLM's `model_prices_and_context_window.json`,
//! which the daemon fetches now and then so models newer than the bundled
//! table are priced too (ADR 0231).

use std::collections::BTreeMap;

use serde_json::{Map, Value};

use crate::pricing::{ModelPrice, normalize_model_key};

const TOKENS_PER_MILLION: f64 = 1_000_000.0;

/// Providers whose own prices are listed; the same models resold elsewhere
/// (Bedrock, OpenRouter, Azure…) are left out.
const FIRST_PARTY: &[&str] =
    &["anthropic", "openai", "gemini", "deepseek", "xai", "mistral", "moonshot", "zai", "minimax", "dashscope"];

const MODES: &[&str] = &["chat", "responses", "completion"];

#[derive(Debug, thiserror::Error)]
pub enum CatalogError {
    #[error("the price list isn't JSON: {0}")]
    Json(#[from] serde_json::Error),
    #[error("the price list isn't an object of models")]
    NotModels,
}

/// The first-party chat models in LiteLLM's price list `json`, under their
/// normalized keys, in USD per 1M tokens.
pub fn from_litellm(json: &str) -> Result<BTreeMap<String, ModelPrice>, CatalogError> {
    let Value::Object(entries) = serde_json::from_str::<Value>(json)? else {
        return Err(CatalogError::NotModels);
    };
    let mut models = BTreeMap::new();
    // A bare key is the provider's own name for its model; take those first.
    let (bare, prefixed): (Vec<_>, Vec<_>) = entries.iter().partition(|(key, _)| !key.contains('/'));
    for (key, entry) in bare.into_iter().chain(prefixed) {
        let Some(entry) = entry.as_object().filter(|entry| is_first_party_chat(entry)) else { continue };
        let Some(price) = price_of(entry) else { continue };
        let key = normalize_model_key(key);
        if !key.is_empty() {
            models.entry(key).or_insert(price);
        }
    }
    Ok(models)
}

fn is_first_party_chat(entry: &Map<String, Value>) -> bool {
    let provider = entry.get("litellm_provider").and_then(Value::as_str).unwrap_or_default();
    let mode = entry.get("mode").and_then(Value::as_str);
    FIRST_PARTY.contains(&provider) && mode.is_none_or(|mode| MODES.contains(&mode))
}

fn price_of(entry: &Map<String, Value>) -> Option<ModelPrice> {
    let rate = |key: &str| entry.get(key).and_then(Value::as_f64).filter(|v| v.is_finite() && *v >= 0.0).map(per_million);
    let input = rate("input_cost_per_token")?;
    let output = rate("output_cost_per_token")?;
    let long_from = long_context_from(entry);
    let long = |key: &str| long_from.and_then(|from| rate(&format!("{key}_above_{}k_tokens", from / 1_000)));
    Some(ModelPrice {
        input,
        cache_read: rate("cache_read_input_token_cost"),
        cache_write: rate("cache_creation_input_token_cost"),
        cache_write_1h: rate("cache_creation_input_token_cost_above_1hr"),
        output,
        long_context_from: long_from,
        input_long_context: long("input_cost_per_token"),
        cache_read_long_context: long("cache_read_input_token_cost"),
        cache_write_long_context: long("cache_creation_input_token_cost"),
        cache_write_1h_long_context: long("cache_creation_input_token_cost_above_1hr"),
        output_long_context: long("output_cost_per_token"),
    })
}

fn per_million(per_token: f64) -> f64 {
    // Rounded so `3e-06` reads back as 3.0, not 2.9999999999999996.
    (per_token * TOKENS_PER_MILLION * 1e9).round() / 1e9
}

/// Where the first of the entry's long-context tiers starts, in tokens: the
/// `N` of an `input_cost_per_token_above_Nk_tokens` key.
fn long_context_from(entry: &Map<String, Value>) -> Option<u64> {
    entry
        .keys()
        .filter_map(|key| key.strip_prefix("input_cost_per_token_above_")?.strip_suffix("k_tokens")?.parse::<u64>().ok())
        .min()
        .map(|thousands| thousands * 1_000)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn first_party_prices_are_read_per_million_with_cache_and_long_context_tiers() {
        let list = json!({
            "sample_spec": {"input_cost_per_token": 0.0, "output_cost_per_token": 0.0, "litellm_provider": "one of", "mode": "one of"},
            "claude-opus-5-5": {"litellm_provider": "anthropic", "mode": "chat", "input_cost_per_token": 4e-06, "output_cost_per_token": 2e-05,
                "cache_read_input_token_cost": 2e-07, "cache_creation_input_token_cost": 5e-06, "cache_creation_input_token_cost_above_1hr": 8e-06},
            "claude-haiku-5-5": {"litellm_provider": "anthropic", "mode": "chat", "input_cost_per_token": 1e-07, "output_cost_per_token": 5e-07,
                "input_cost_per_token_above_100k_tokens": 5e-07, "output_cost_per_token_above_100k_tokens": 2.5e-06,
                "input_cost_per_token_above_100k_tokens_batches": 2.5e-07},
            "gemini/gemini-4-neon": {"litellm_provider": "gemini", "mode": "chat", "input_cost_per_token": 3e-06, "output_cost_per_token": 1.5e-05},
            "openrouter/google/gemini-4-neon": {"litellm_provider": "openrouter", "mode": "chat", "input_cost_per_token": 9e-06, "output_cost_per_token": 9e-05},
            "bedrock/anthropic.claude-opus-5-5": {"litellm_provider": "bedrock", "mode": "chat", "input_cost_per_token": 6e-06, "output_cost_per_token": 3e-05},
            "gpt-6.2-sol": {"litellm_provider": "openai", "mode": "responses", "input_cost_per_token": 2e-06, "output_cost_per_token": 1e-05},
            "dall-e-9": {"litellm_provider": "openai", "mode": "image_generation", "input_cost_per_token": 1e-06, "output_cost_per_token": 1e-06},
            "text-embedding-9": {"litellm_provider": "openai", "mode": "embedding", "input_cost_per_token": 1e-08}
        });
        let models = from_litellm(&list.to_string()).expect("reads");
        assert_eq!(
            models.keys().map(String::as_str).collect::<Vec<_>>(),
            ["claude-haiku-5-5", "claude-opus-5-5", "gemini-4-neon", "gpt-6.2-sol"]
        );

        let opus = &models["claude-opus-5-5"];
        assert_eq!((opus.input, opus.output), (4.0, 20.0));
        assert_eq!((opus.cache_read, opus.cache_write, opus.cache_write_1h), (Some(0.2), Some(5.0), Some(8.0)));
        assert_eq!(opus.long_context_from, None);

        let haiku = &models["claude-haiku-5-5"];
        assert_eq!(haiku.long_context_from, Some(100_000));
        assert_eq!((haiku.input_long_context, haiku.output_long_context), (Some(0.5), Some(2.5)));

        assert_eq!(models["gemini-4-neon"].input, 3.0, "Google's own price, not a reseller's");
    }

    #[test]
    fn what_isn_t_a_price_list_is_refused() {
        assert!(from_litellm("[]").is_err());
        assert!(from_litellm("<html>").is_err());
        assert!(from_litellm("{}").expect("an empty list").is_empty());
    }
}
