//! Bundled offline API-equivalent pricing, model normalization, overrides, and aliases.

use std::collections::{BTreeMap, HashSet};
use std::sync::OnceLock;

use serde::{Deserialize, Serialize};

const RAW_PRICES: &str = include_str!("prices.json");
const TOKENS_PER_MILLION: f64 = 1_000_000.0;
const DEFAULT_LONG_CONTEXT_FROM: u64 = 200_000;

/// Token counts for one usage record (or rolled-up total).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct TokenCounts {
    /// Uncached input tokens read.
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub input: u64,
    /// Tokens read from prompt cache.
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub cache_read: u64,
    /// Tokens written to prompt cache (5-minute / standard tier).
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub cache_write: u64,
    /// Tokens written to 1-hour prompt cache tier.
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub cache_write_1h: u64,
    /// Output tokens written (includes `reasoning`).
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub output: u64,
    /// Subset of `output` spent on thinking / reasoning.
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub reasoning: u64,
}

impl TokenCounts {
    pub fn total(&self) -> u64 {
        self.input
            .saturating_add(self.cache_read)
            .saturating_add(self.cache_write)
            .saturating_add(self.cache_write_1h)
            .saturating_add(self.output)
    }

    pub fn prompt_total(&self) -> u64 {
        self.input.saturating_add(self.cache_read).saturating_add(self.cache_write).saturating_add(self.cache_write_1h)
    }

    pub fn total_cache_write(&self) -> u64 {
        self.cache_write.saturating_add(self.cache_write_1h)
    }

    pub fn add_assign(&mut self, other: Self) {
        self.input = self.input.saturating_add(other.input);
        self.cache_read = self.cache_read.saturating_add(other.cache_read);
        self.cache_write = self.cache_write.saturating_add(other.cache_write);
        self.cache_write_1h = self.cache_write_1h.saturating_add(other.cache_write_1h);
        self.output = self.output.saturating_add(other.output);
        self.reasoning = self.reasoning.saturating_add(other.reasoning);
    }
}

/// USD per 1M tokens for one model.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct ModelPrice {
    pub input: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_read: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_write: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_write_1h: Option<f64>,
    pub output: f64,
    /// Prompt size, in tokens, past which the `*_long_context` rates apply;
    /// 200K when unset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(type = "number | null"))]
    pub long_context_from: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_long_context: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_read_long_context: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_write_long_context: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_write_1h_long_context: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_long_context: Option<f64>,
}

/// User-defined USD per 1M rates for a model.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct PriceOverride {
    pub input: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_read: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_write: Option<f64>,
    pub output: f64,
}

impl From<&PriceOverride> for ModelPrice {
    fn from(o: &PriceOverride) -> Self {
        Self {
            input: o.input.max(0.0),
            cache_read: o.cache_read.map(|v| v.max(0.0)),
            cache_write: o.cache_write.map(|v| v.max(0.0)),
            cache_write_1h: None,
            output: o.output.max(0.0),
            long_context_from: None,
            input_long_context: None,
            cache_read_long_context: None,
            cache_write_long_context: None,
            cache_write_1h_long_context: None,
            output_long_context: None,
        }
    }
}

/// Persisted custom prices and aliases (`$SILT_HOME/usage_prices.json`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct PriceOverrides {
    #[serde(default)]
    pub overrides: BTreeMap<String, PriceOverride>,
    #[serde(default)]
    pub aliases: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub enum CostSource {
    Bundled,
    /// The price list the daemon fetched, newer than the bundled one.
    Fetched,
    Override,
    Reported,
    Local,
    Unpriced,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct CostBreakdown {
    pub input: f64,
    pub cache_read: f64,
    pub cache_write: f64,
    pub output: f64,
    pub total: f64,
}

impl CostBreakdown {
    pub fn add_assign(&mut self, other: Self) {
        self.input += other.input;
        self.cache_read += other.cache_read;
        self.cache_write += other.cache_write;
        self.output += other.output;
        self.total += other.total;
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PricedUsage {
    pub cost: CostBreakdown,
    pub cache_savings_usd: f64,
    pub source: CostSource,
}

#[derive(Deserialize)]
struct BundledSnapshot {
    snapshot: String,
    models: BTreeMap<String, ModelPrice>,
}

fn bundled_snapshot() -> &'static BundledSnapshot {
    static SNAPSHOT: OnceLock<BundledSnapshot> = OnceLock::new();
    SNAPSHOT.get_or_init(|| serde_json::from_str(RAW_PRICES).expect("bundled prices.json is valid"))
}

/// Price lookup combining the bundled offline table, a fetched price list
/// where there is one, and user overrides and aliases, which win.
#[derive(Debug, Clone)]
pub struct PriceBook {
    snapshot: String,
    bundled: BTreeMap<String, ModelPrice>,
    fetched: BTreeMap<String, ModelPrice>,
    overrides: PriceOverrides,
}

impl Default for PriceBook {
    fn default() -> Self {
        Self::new(PriceOverrides::default())
    }
}

impl PriceBook {
    pub fn new(overrides: PriceOverrides) -> Self {
        let bundled = bundled_snapshot();
        Self { snapshot: bundled.snapshot.clone(), bundled: bundled.models.clone(), fetched: BTreeMap::new(), overrides }
    }

    /// Prices models from `fetched` ([`crate::catalog::from_litellm`])
    /// before the bundled table.
    #[must_use]
    pub fn with_fetched(mut self, fetched: BTreeMap<String, ModelPrice>) -> Self {
        self.fetched = fetched;
        self
    }

    pub fn snapshot(&self) -> &str {
        &self.snapshot
    }

    pub fn bundled(&self) -> &BTreeMap<String, ModelPrice> {
        &self.bundled
    }

    pub fn overrides(&self) -> &PriceOverrides {
        &self.overrides
    }

    /// Resolves a model identifier to its price, where that came from, and the key it was found under.
    pub fn lookup(&self, raw_model: &str) -> Option<(ModelPrice, CostSource, String)> {
        let mut current = normalize_model_key(raw_model);
        if current.is_empty() {
            return None;
        }
        let mut visited = HashSet::new();
        for _ in 0..8 {
            if !visited.insert(current.clone()) {
                break;
            }
            if let Some(target) = self.overrides.aliases.get(&current).or_else(|| self.overrides.aliases.get(raw_model)) {
                let next = normalize_model_key(target);
                if !next.is_empty() && next != current {
                    current = next;
                    continue;
                }
            }
            break;
        }

        for candidate in candidate_keys(&current) {
            if let Some(o) = self.overrides.overrides.get(&candidate) {
                return Some((ModelPrice::from(o), CostSource::Override, candidate));
            }
        }
        if let Some(o) = self.overrides.overrides.get(raw_model) {
            return Some((ModelPrice::from(o), CostSource::Override, raw_model.to_owned()));
        }
        for candidate in candidate_keys(&current) {
            if let Some(price) = self.fetched.get(&candidate) {
                return Some((price.clone(), CostSource::Fetched, candidate));
            }
            if let Some(price) = self.bundled.get(&candidate) {
                return Some((price.clone(), CostSource::Bundled, candidate));
            }
        }
        None
    }

    /// Estimates the API-equivalent cost and cache savings for one usage entry.
    pub fn price(&self, tokens: TokenCounts, model: Option<&str>, reported_cost_usd: Option<f64>, local: bool) -> PricedUsage {
        if local {
            return PricedUsage { cost: CostBreakdown::default(), cache_savings_usd: 0.0, source: CostSource::Local };
        }
        if let Some((price, source, _)) = model.and_then(|m| self.lookup(m)) {
            let long = tokens.prompt_total() > price.long_context_from.unwrap_or(DEFAULT_LONG_CONTEXT_FROM);
            let input_rate = if long { price.input_long_context.unwrap_or(price.input) } else { price.input };
            let output_rate = if long { price.output_long_context.unwrap_or(price.output) } else { price.output };
            let cache_read_rate = if long {
                price.cache_read_long_context.or(price.cache_read).unwrap_or(input_rate)
            } else {
                price.cache_read.unwrap_or(input_rate)
            };
            let cache_write_5m_rate = if long {
                price.cache_write_long_context.or(price.cache_write).unwrap_or(input_rate)
            } else {
                price.cache_write.unwrap_or(input_rate)
            };
            let cache_write_1h_rate = if long {
                price
                    .cache_write_1h_long_context
                    .or(price.cache_write_1h)
                    .or(price.cache_write_long_context)
                    .or(price.cache_write)
                    .unwrap_or(input_rate)
            } else {
                price.cache_write_1h.or(price.cache_write).unwrap_or(input_rate)
            };

            let input = (tokens.input as f64 / TOKENS_PER_MILLION) * input_rate;
            let cache_read = (tokens.cache_read as f64 / TOKENS_PER_MILLION) * cache_read_rate;
            let cache_write = (tokens.cache_write as f64 / TOKENS_PER_MILLION) * cache_write_5m_rate
                + (tokens.cache_write_1h as f64 / TOKENS_PER_MILLION) * cache_write_1h_rate;
            let output = (tokens.output as f64 / TOKENS_PER_MILLION) * output_rate;
            let total = input + cache_read + cache_write + output;
            let full_read_cost = (tokens.cache_read as f64 / TOKENS_PER_MILLION) * input_rate;
            let cache_savings_usd = (full_read_cost - cache_read).max(0.0);

            return PricedUsage {
                cost: CostBreakdown { input, cache_read, cache_write, output, total },
                cache_savings_usd,
                source,
            };
        }
        if let Some(reported) = reported_cost_usd.filter(|v| v.is_finite() && *v > 0.0) {
            let total_tokens = tokens.total().max(1) as f64;
            let input = reported * (tokens.input as f64 / total_tokens);
            let cache_read = reported * (tokens.cache_read as f64 / total_tokens);
            let cache_write = reported * (tokens.total_cache_write() as f64 / total_tokens);
            let output = (reported - input - cache_read - cache_write).max(0.0);
            return PricedUsage {
                cost: CostBreakdown { input, cache_read, cache_write, output, total: reported },
                cache_savings_usd: 0.0,
                source: CostSource::Reported,
            };
        }
        PricedUsage { cost: CostBreakdown::default(), cache_savings_usd: 0.0, source: CostSource::Unpriced }
    }
}

/// Normalizes a raw model identifier into a canonical lowercase key.
pub fn normalize_model_key(raw: &str) -> String {
    let mut s = raw.trim().to_ascii_lowercase();
    // Strip known provider/router prefixes.
    for prefix in [
        "anthropic/",
        "openai/",
        "google/",
        "gemini/",
        "openrouter/",
        "bedrock/",
        "vertex/",
        "vertex_ai/",
        "github-copilot/",
        "copilot/",
        "opencode/",
        "xai/",
        "deepseek/",
        "moonshot/",
        "zhipu/",
        "alibaba/",
        "qwen/",
        "mistral/",
    ] {
        if let Some(rest) = s.strip_prefix(prefix) {
            s = rest.to_owned();
        }
    }
    // Strip region/vendor prefixes like `us.anthropic.claude-sonnet-4-5-20250929-v1:0`.
    if let Some(idx) = s.find("anthropic.") {
        s = s[idx + "anthropic.".len()..].to_owned();
    }
    // Strip bracketed context variants like `[1m]` or `[200k]`.
    if let Some(idx) = s.find('[') {
        s.truncate(idx);
    }
    // Strip colon suffixes like `:thinking`, `:0`, `-v1:0`.
    if let Some(idx) = s.find(':') {
        s.truncate(idx);
    }
    if let Some(stripped) = s.strip_suffix("-v1").or_else(|| s.strip_suffix("-v2")) {
        s = stripped.to_owned();
    }
    s = without_slash_part(&s).to_owned();
    // Agents' model pickers name models as people read them, `Gemini 4 Neon`,
    // and Claude's without its family, `Opus 5.5`.
    let s = s.split_whitespace().collect::<Vec<_>>().join("-");
    let names_claude_tier = ["opus-", "sonnet-", "haiku-", "fable-", "mythos-"].iter().any(|tier| s.starts_with(tier));
    if names_claude_tier { format!("claude-{s}") } else { s }
}

/// The model in `provider/model` or `model/effort`, as routers and Codex
/// write them.
fn without_slash_part(s: &str) -> &str {
    let Some((head, tail)) = s.split_once('/') else {
        return s;
    };
    if ["minimal", "none", "low", "medium", "high", "xhigh", "max"].contains(&tail) { head } else { tail }
}

/// Generates progressively generalized lookup keys for a normalized model name.
fn candidate_keys(normalized: &str) -> Vec<String> {
    let mut keys = Vec::new();
    let mut push = |k: String| {
        if !k.is_empty() && !keys.contains(&k) {
            keys.push(k);
        }
    };
    push(normalized.to_owned());

    // Antigravity names a model with its tier and thinking level, as
    // `gemini-4-hydrogen-tiered-high`.
    let mut base = normalized.to_owned();
    for suffix in ["-fast", "-thinking", "-high", "-medium", "-low", "-xhigh", "-max", "-tiered"] {
        if let Some(stripped) = base.strip_suffix(suffix) {
            push(stripped.to_owned());
            base = stripped.to_owned();
        }
    }

    // Strip 8-digit date suffixes (`claude-opus-4-6-20260205`, `gpt-5.4-2026-03-01`).
    for seed in [normalized.to_owned(), base] {
        if let Some(stripped) = strip_date_suffix(&seed) {
            push(stripped.to_owned());
            // Also normalize dot/dash minor version (`claude-sonnet-4.6` <-> `claude-sonnet-4-6`).
            if stripped.starts_with("claude-") {
                push(stripped.replace('.', "-"));
            }
        }
        if seed.starts_with("claude-") {
            push(seed.replace('.', "-"));
        }
    }

    // Normalize `claude-4-6-opus` -> `claude-opus-4-6` ordering occasionally emitted by proxies.
    if let Some(reordered) = reorder_claude_family(normalized) {
        push(reordered);
    }

    keys
}

fn strip_date_suffix(s: &str) -> Option<&str> {
    // Match `-YYYYMMDD`
    if s.len() > 9 {
        let (head, tail) = s.split_at(s.len() - 9);
        if tail.starts_with('-') && tail[1..].bytes().all(|b| b.is_ascii_digit()) {
            return Some(head);
        }
    }
    // Match `-YYYY-MM-DD`
    if s.len() > 11 {
        let (head, tail) = s.split_at(s.len() - 11);
        let b = tail.as_bytes();
        if b[0] == b'-'
            && b[5] == b'-'
            && b[8] == b'-'
            && b[1..5].iter().all(u8::is_ascii_digit)
            && b[6..8].iter().all(u8::is_ascii_digit)
            && b[9..11].iter().all(u8::is_ascii_digit)
        {
            return Some(head);
        }
    }
    None
}

fn reorder_claude_family(s: &str) -> Option<String> {
    let rest = s.strip_prefix("claude-")?;
    for tier in ["opus", "sonnet", "haiku"] {
        if let Some(ver) = rest.strip_suffix(&format!("-{tier}")) {
            return Some(format!("claude-{tier}-{}", ver.replace('.', "-")));
        }
    }
    None
}
