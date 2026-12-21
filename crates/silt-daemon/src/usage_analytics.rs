//! Daemon-side token usage & API-equivalent cost analytics (ADR 0223):
//! reads indexed `usage_rows` off-core, joins them with thread/project/workspace
//! metadata, persists custom model price overrides in `$SILT_HOME/usage_prices.json`,
//! and runs pure `silt-usage` aggregation.

use std::collections::HashMap;
use std::future::Future;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use silt_proto::view::{PriceOverride, PriceOverrides, Resolution, ThreadUsageView, TokenCounts, UsageOverview, UsagePricesView};
use silt_store::UsageRow;
use silt_types::{FamilyId, ThreadId};
use silt_usage::{PriceBook, Query, UsageRecord};

use crate::core::{Core, CoreError};

const PRICE_OVERRIDES_FILE: &str = "usage_prices.json";

#[derive(Debug, Clone)]
pub(crate) struct UsageOverviewParams {
    pub(crate) since_ms: Option<i64>,
    pub(crate) until_ms: Option<i64>,
    pub(crate) tz_offset_minutes: i32,
    pub(crate) resolution: Resolution,
    pub(crate) workspace: Option<String>,
    pub(crate) project: Option<String>,
    pub(crate) agent: Option<String>,
    pub(crate) include_subagents: bool,
}

#[derive(Debug, Clone)]
struct ThreadMeta {
    family: FamilyId,
    title: Option<String>,
    project_id: Option<String>,
    project_name: Option<String>,
    workspace_id: String,
    workspace_name: String,
    server: Option<String>,
    local_only: bool,
}

impl ThreadMeta {
    fn matches_workspace(&self, filter: Option<&str>) -> bool {
        let Some(ws) = filter.map(str::trim).filter(|ws| !ws.is_empty() && *ws != "all") else {
            return true;
        };
        if ws == "local" {
            return self.local_only || self.server.is_none();
        }
        if let Some(server) = ws.strip_prefix("server:") {
            return self.server.as_deref() == Some(server);
        }
        self.workspace_id == ws || self.workspace_name == ws
    }
}

fn now_ms() -> i64 {
    i64::try_from(SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis()).unwrap_or(i64::MAX)
}

/// Loads custom model price overrides & aliases from `$SILT_HOME/usage_prices.json`.
pub(crate) fn load_price_overrides(data_dir: &Path) -> PriceOverrides {
    let path = data_dir.join(PRICE_OVERRIDES_FILE);
    let text = match std::fs::read(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return PriceOverrides::default(),
        Err(error) => {
            tracing::warn!(path = %path.display(), %error, "usage price overrides can't be read; using bundled prices");
            return PriceOverrides::default();
        }
    };
    serde_json::from_slice(&text).unwrap_or_else(|error| {
        tracing::warn!(path = %path.display(), %error, "usage price overrides aren't valid; using bundled prices");
        PriceOverrides::default()
    })
}

/// Prices from the overrides, then the fetched list, then the bundled table;
/// a fetched list a day old is fetched again for next time.
fn price_book(data_dir: &Path, overrides: PriceOverrides) -> PriceBook {
    crate::model_prices::refresh_when_old(data_dir);
    PriceBook::new(overrides).with_fetched(crate::model_prices::kept(data_dir))
}

fn validate_rate(label: &str, value: f64) -> Result<(), CoreError> {
    if !value.is_finite() || value < 0.0 {
        return Err(CoreError::Invalid(format!("{label} must be a non-negative finite number")));
    }
    Ok(())
}

/// Validates and atomically writes custom model price overrides & aliases.
pub(crate) fn save_price_overrides(data_dir: &Path, incoming: PriceOverrides) -> Result<PriceOverrides, CoreError> {
    let mut cleaned = PriceOverrides::default();
    for (raw_key, rate) in incoming.overrides {
        let key = raw_key.trim().to_owned();
        if key.is_empty() {
            continue;
        }
        validate_rate("input", rate.input)?;
        validate_rate("output", rate.output)?;
        if let Some(v) = rate.cache_read {
            validate_rate("cache_read", v)?;
        }
        if let Some(v) = rate.cache_write {
            validate_rate("cache_write", v)?;
        }
        cleaned.overrides.insert(
            key,
            PriceOverride { input: rate.input, cache_read: rate.cache_read, cache_write: rate.cache_write, output: rate.output },
        );
    }
    for (raw_from, raw_to) in incoming.aliases {
        let from = raw_from.trim().to_owned();
        let to = raw_to.trim().to_owned();
        if from.is_empty() || to.is_empty() || from == to {
            continue;
        }
        cleaned.aliases.insert(from, to);
    }
    let path = data_dir.join(PRICE_OVERRIDES_FILE);
    let json = serde_json::to_vec_pretty(&cleaned).map_err(|error| CoreError::Invalid(error.to_string()))?;
    crate::design::write_atomically(&path, &json)?;
    Ok(cleaned)
}

/// The model a usage row is priced as. Daemons before this one recorded an
/// ACP turn with no model, or with its picker's id (`opus`), so such a row
/// takes its thread's model setting and the model that choice stands for.
#[derive(Default)]
struct PricedModels {
    seen: HashMap<String, crate::acp::SeenModels>,
    runs: HashMap<ThreadId, std::collections::BTreeMap<String, String>>,
}

impl PricedModels {
    async fn load(store: &silt_store::Store, data_dir: &Path) -> Self {
        let runs = store.agent_runs().await.unwrap_or_else(|error| {
            tracing::warn!(%error, "agent runs can't be read; usage without a model stays unpriced");
            HashMap::new()
        });
        Self {
            seen: crate::acp::seen_models(data_dir),
            runs: runs.into_iter().map(|(thread, run)| (thread, run.settings)).collect(),
        }
    }

    /// A choice resolved to a name, `Opus 5.5`, reads as the model it's
    /// priced as, so it adds up with the rows that named that model.
    fn model_of(&self, row: &UsageRow, prices: &PriceBook) -> Option<String> {
        let seen = self.seen.get(&row.agent);
        // A subagent may run on another model than the one the thread chose.
        let chosen = || {
            if !row.side.is_empty() {
                return None;
            }
            let setting = seen.map_or("model", |seen| seen.setting.as_str());
            self.runs.get(&row.thread)?.get(setting).cloned()
        };
        let model = row.model.clone().or_else(chosen)?;
        let Some(named) = seen.and_then(|seen| seen.named.get(&model)).filter(|named| **named != model) else {
            return Some(model);
        };
        Some(prices.lookup(named).map_or_else(|| named.clone(), |(_, _, key)| key))
    }
}

fn to_usage_record(row: UsageRow, meta: &ThreadMeta, models: &PricedModels, prices: &PriceBook) -> UsageRecord {
    let model = models.model_of(&row, prices);
    UsageRecord {
        thread_id: row.thread.to_string(),
        family_id: meta.family.to_string(),
        thread_title: meta.title.clone(),
        project_id: meta.project_id.clone(),
        project_name: meta.project_name.clone(),
        workspace_name: Some(meta.workspace_name.clone()),
        agent: row.agent,
        model,
        is_subagent: !row.side.is_empty(),
        time_ms: row.time_ms,
        tokens: TokenCounts {
            input: row.input_tokens,
            cache_read: row.cache_read_tokens,
            cache_write: row.cache_write_tokens,
            cache_write_1h: row.cache_write_1h_tokens,
            output: row.output_tokens,
            reasoning: row.reasoning_tokens,
        },
        reported_cost_usd: row.cost_micros.map(|m| m as f64 / 1_000_000.0),
        local: row.is_local,
    }
}

impl Core {
    /// Lightweight in-memory snapshot of thread/project/workspace metadata for
    /// joining with `usage_rows` off-core.
    fn usage_thread_meta(&self) -> HashMap<ThreadId, ThreadMeta> {
        let mut out = HashMap::new();
        for record in self.thread_records().values() {
            if silt_types::is_memory(&record.repo) {
                continue;
            }
            let repo = if record.repo.is_empty() { record.repo_root.display().to_string() } else { record.repo.clone() };
            let personal = silt_types::is_personal(&record.repo);
            let (project_id, project_name) =
                if personal { (None, None) } else { (Some(repo.clone()), Some(silt_proto::project_name(&repo))) };
            let ws = self.family_workspace(record.family);
            let title = self
                .digested(record.family)
                .and_then(|digest| digest.threads.get(&record.id))
                .and_then(|thread| thread.summary.title().map(str::to_owned));
            out.insert(
                record.id,
                ThreadMeta {
                    family: record.family,
                    title,
                    project_id,
                    project_name,
                    workspace_id: ws.id.to_string(),
                    workspace_name: ws.name.clone(),
                    server: self.remote_of(record.family).map(|remote| remote.config.url.clone()),
                    local_only: self.homes.get(&record.family) == Some(&crate::homes::Home::Local),
                },
            );
        }
        out
    }

    pub(crate) fn usage_overview(
        &self,
        params: UsageOverviewParams,
    ) -> impl Future<Output = Result<UsageOverview, CoreError>> + use<> {
        let store = self.store.clone();
        let usage_rows = self.usage_rows.clone();
        let data_dir = self.data_dir.clone();
        let meta = self.usage_thread_meta();
        async move {
            match usage_rows {
                Some(ref indexer) => {
                    indexer.catch_up_all().await?;
                }
                None => {
                    crate::usage_rows::catch_up_all_in(&store).await?;
                }
            }
            let overrides = load_price_overrides(&data_dir);
            let prices = price_book(&data_dir, overrides);
            let models = PricedModels::load(&store, &data_dir).await;
            let rows = store.usage_rows(params.since_ms, params.until_ms).await?;
            let records: Vec<UsageRecord> = rows
                .into_iter()
                .filter_map(|row| {
                    let info = meta.get(&row.thread)?;
                    info.matches_workspace(params.workspace.as_deref()).then(|| to_usage_record(row, info, &models, &prices))
                })
                .collect();
            let query = Query {
                since_ms: params.since_ms,
                until_ms: params.until_ms.unwrap_or_else(now_ms),
                tz_offset_minutes: params.tz_offset_minutes,
                resolution: params.resolution,
                project: params.project,
                agent: params.agent,
                include_subagents: params.include_subagents,
                indexing: false,
                indexing_behind: 0,
            };
            Ok(silt_usage::aggregate(&records, &query, &prices))
        }
    }

    pub(crate) fn thread_usage(
        &self,
        selector: &str,
    ) -> Result<impl Future<Output = Result<ThreadUsageView, CoreError>> + use<>, CoreError> {
        let id = self.find_thread(selector)?;
        let record = self.threads.get(&id).ok_or_else(|| CoreError::Invalid(format!("no thread named {selector}")))?;
        let family = record.family;
        let store = self.store.clone();
        let usage_rows = self.usage_rows.clone();
        let data_dir = self.data_dir.clone();
        let meta: HashMap<ThreadId, ThreadMeta> =
            self.usage_thread_meta().into_iter().filter(|(_, info)| info.family == family).collect();
        Ok(async move {
            match usage_rows {
                Some(ref indexer) => {
                    indexer.catch_up(family).await?;
                }
                None => {
                    crate::usage_rows::catch_up_family_in(&store, family).await?;
                }
            }
            let overrides = load_price_overrides(&data_dir);
            let prices = price_book(&data_dir, overrides);
            let models = PricedModels::load(&store, &data_dir).await;
            let rows = store.usage_rows_for_family(family).await?;
            let records: Vec<UsageRecord> = rows
                .into_iter()
                .filter_map(|row| meta.get(&row.thread).map(|info| to_usage_record(row, info, &models, &prices)))
                .collect();
            Ok(silt_usage::summarize_thread(&records, &id.to_string(), &family.to_string(), &prices))
        })
    }

    pub(crate) fn usage_prices(&self) -> impl Future<Output = Result<UsagePricesView, CoreError>> + use<> {
        let store = self.store.clone();
        let usage_rows = self.usage_rows.clone();
        let data_dir = self.data_dir.clone();
        let meta = self.usage_thread_meta();
        async move { build_prices_view(store, usage_rows, data_dir, meta).await }
    }

    pub(crate) fn set_usage_prices(
        &self,
        overrides: PriceOverrides,
    ) -> impl Future<Output = Result<UsagePricesView, CoreError>> + use<> {
        let store = self.store.clone();
        let usage_rows = self.usage_rows.clone();
        let data_dir = self.data_dir.clone();
        let meta = self.usage_thread_meta();
        async move {
            save_price_overrides(&data_dir, overrides)?;
            build_prices_view(store, usage_rows, data_dir, meta).await
        }
    }
}

async fn build_prices_view(
    store: silt_store::Store,
    usage_rows: Option<crate::usage_rows::UsageRows>,
    data_dir: std::path::PathBuf,
    meta: HashMap<ThreadId, ThreadMeta>,
) -> Result<UsagePricesView, CoreError> {
    match usage_rows {
        Some(ref indexer) => {
            indexer.catch_up_all().await?;
        }
        None => {
            crate::usage_rows::catch_up_all_in(&store).await?;
        }
    }
    let overrides = load_price_overrides(&data_dir);
    let prices = price_book(&data_dir, overrides.clone());
    let models = PricedModels::load(&store, &data_dir).await;
    let rows = store.usage_rows(None, None).await?;
    let records: Vec<UsageRecord> = rows
        .into_iter()
        .filter_map(|row| meta.get(&row.thread).map(|info| to_usage_record(row, info, &models, &prices)))
        .collect();
    let unpriced = silt_usage::unpriced_models(&records, &prices);
    Ok(UsagePricesView {
        snapshot: prices.snapshot().to_owned(),
        editable: true,
        bundled: prices.bundled().clone(),
        overrides,
        unpriced,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn price_overrides_round_trip_and_reject_invalid_rates() {
        let dir = tempfile::tempdir().expect("dir");
        assert_eq!(load_price_overrides(dir.path()), PriceOverrides::default());

        let mut valid = PriceOverrides::default();
        valid.overrides.insert(
            " my-custom-model ".into(),
            PriceOverride { input: 1.5, cache_read: Some(0.15), cache_write: None, output: 6.0 },
        );
        valid.aliases.insert("internal-opus".into(), "claude-opus-4-6".into());
        let saved = save_price_overrides(dir.path(), valid).expect("saves");
        assert!(saved.overrides.contains_key("my-custom-model"));
        assert_eq!(load_price_overrides(dir.path()), saved);

        let mut bad = PriceOverrides::default();
        bad.overrides.insert("bad".into(), PriceOverride { input: -1.0, cache_read: None, cache_write: None, output: 2.0 });
        assert!(save_price_overrides(dir.path(), bad).is_err());
    }

    #[test]
    fn a_turn_without_its_model_or_with_a_picker_s_id_is_priced_as_the_model_chosen() {
        let (chosen, other) = (ThreadId(1), ThreadId(2));
        let claude = crate::acp::SeenModels {
            setting: "model".into(),
            named: [("opus", "Opus 5.5"), ("claude-opus-4-8", "claude-opus-4-8")]
                .map(|(id, model)| (id.to_owned(), model.to_owned()))
                .into(),
        };
        let models = PricedModels {
            seen: [("claude-acp".to_owned(), claude)].into(),
            runs: [(chosen, [("model".to_owned(), "opus".to_owned())].into())].into(),
        };
        let row = |thread, side: &str, model: Option<&str>| UsageRow {
            thread,
            message_key: "m".into(),
            family: FamilyId(1),
            side: side.into(),
            time_ms: 0,
            agent: "claude-acp".into(),
            model: model.map(str::to_owned),
            input_tokens: 1,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
            cache_write_1h_tokens: 0,
            output_tokens: 1,
            reasoning_tokens: 0,
            cost_micros: None,
            is_local: false,
        };

        let prices = PriceBook::default();
        let model_of = |row: UsageRow| models.model_of(&row, &prices);
        assert_eq!(model_of(row(other, "", Some("opus"))).as_deref(), Some("claude-opus-5-5"), "as the rows naming it");
        assert_eq!(model_of(row(chosen, "", None)).as_deref(), Some("claude-opus-5-5"));
        assert_eq!(model_of(row(other, "", Some("claude-haiku-5-5"))).as_deref(), Some("claude-haiku-5-5"));
        assert_eq!(model_of(row(other, "", Some("claude-opus-4-8"))).as_deref(), Some("claude-opus-4-8"));
        assert_eq!(model_of(row(chosen, "explore", None)), None, "a subagent may run on another model");
        assert_eq!(model_of(row(other, "", None)), None);
    }
}
