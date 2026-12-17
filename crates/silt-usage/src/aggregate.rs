//! Pure multi-dimensional aggregation for Settings › Usage, Thread Details, MR review, and CLI.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use serde::{Deserialize, Serialize};

use crate::pricing::{CostBreakdown, CostSource, ModelPrice, PriceBook, PriceOverrides, TokenCounts, normalize_model_key};

/// Time bucketing resolution for the activity chart and time breakdown table.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub enum Resolution {
    Hour,
    Day,
}

/// One deduplicated usage observation belonging to a thread.
#[derive(Debug, Clone)]
pub struct UsageRecord {
    pub thread_id: String,
    pub family_id: String,
    pub thread_title: Option<String>,
    pub project_id: Option<String>,
    pub project_name: Option<String>,
    pub workspace_name: Option<String>,
    /// Canonical agent key (`claude-code`, `codex`, `antigravity-cli`, `gemini-cli`, `opencode`, `copilot-cli`, `local`, …).
    pub agent: String,
    pub model: Option<String>,
    pub is_subagent: bool,
    pub time_ms: i64,
    pub tokens: TokenCounts,
    pub reported_cost_usd: Option<f64>,
    pub local: bool,
}

/// Filter & bucketing parameters for [`aggregate`].
#[derive(Debug, Clone)]
pub struct Query {
    /// Inclusive lower bound in epoch ms (`None` for all-time).
    pub since_ms: Option<i64>,
    /// Inclusive upper bound in epoch ms (typically `now_ms`).
    pub until_ms: i64,
    /// Client's local timezone offset from UTC in minutes (e.g. `-480` for PST, `+60` for CET).
    pub tz_offset_minutes: i32,
    pub resolution: Resolution,
    /// Optional project filter (`"chats"` matches projectless chats; otherwise matches project id or name).
    pub project: Option<String>,
    /// Optional agent filter (canonical key).
    pub agent: Option<String>,
    pub include_subagents: bool,
    /// Whether the background indexer is still catching up.
    pub indexing: bool,
    /// Number of families still behind in the indexer.
    pub indexing_behind: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct UsageOverview {
    pub total_cost_usd: f64,
    pub cost_by_type: CostBreakdown,
    pub cache_savings_usd: f64,
    pub tokens: TokenCounts,
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub total_tokens: u64,
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub unpriced_tokens: u64,
    pub unpriced_models: Vec<UnpricedModel>,
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub threads: u64,
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub turns: u64,
    pub resolution: Resolution,
    pub series: Vec<UsageBucket>,
    pub agents: Vec<AgentUsageRow>,
    pub projects: Vec<ProjectUsageRow>,
    pub models: Vec<ModelUsageRow>,
    pub top_threads: Vec<ThreadUsageRow>,
    /// Distinct projects available in the unfiltered scope (for the project dropdown).
    pub available_projects: Vec<UsageProjectOption>,
    /// Distinct agents available in the unfiltered scope (for the agent filter chips).
    pub available_agents: Vec<String>,
    pub price_snapshot: String,
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub bundled_model_count: u64,
    pub indexing: bool,
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub indexing_behind: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct UsageProjectOption {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct UnpricedModel {
    pub model: String,
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub tokens: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct UsageBucket {
    /// Sortable key (`YYYY-MM-DD` or `YYYY-MM-DDTHH`).
    pub key: String,
    /// Human label (`Dec 15` or `14:00`).
    pub label: String,
    pub total_cost_usd: f64,
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub total_tokens: u64,
    pub cost_by_agent: BTreeMap<String, f64>,
    #[cfg_attr(feature = "ts", ts(type = "Record<string, number>"))]
    pub tokens_by_agent: BTreeMap<String, u64>,
    pub cost_by_project: BTreeMap<String, f64>,
    #[cfg_attr(feature = "ts", ts(type = "Record<string, number>"))]
    pub tokens_by_project: BTreeMap<String, u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct AgentUsageRow {
    pub agent: String,
    pub cost_usd: f64,
    pub tokens: TokenCounts,
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub total_tokens: u64,
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub threads: u64,
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub turns: u64,
    pub local: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct ProjectUsageRow {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<String>,
    pub is_chat: bool,
    pub agents: Vec<String>,
    pub cost_usd: f64,
    pub tokens: TokenCounts,
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub total_tokens: u64,
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub threads: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct ModelProjectShare {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<String>,
    pub is_chat: bool,
    pub cost_usd: f64,
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub total_tokens: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct ModelUsageRow {
    pub model: String,
    pub agent: String,
    pub cost_usd: f64,
    pub cost_by_type: CostBreakdown,
    pub cache_savings_usd: f64,
    pub tokens: TokenCounts,
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub total_tokens: u64,
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub threads: u64,
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub turns: u64,
    pub cost_source: CostSource,
    pub local: bool,
    pub projects: Vec<ModelProjectShare>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct ThreadUsageRow {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub project: String,
    pub agent: String,
    pub models: Vec<String>,
    pub cost_usd: f64,
    pub tokens: TokenCounts,
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub total_tokens: u64,
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub turns: u64,
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub subagent_runs: u64,
    pub local: bool,
}

/// Usage summary for one thread and its family (Thread Details, MR review, `silt show`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct ThreadUsageView {
    pub thread_id: String,
    pub family_id: String,
    pub cost_usd: f64,
    pub cost_by_type: CostBreakdown,
    pub cache_savings_usd: f64,
    pub tokens: TokenCounts,
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub total_tokens: u64,
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub unpriced_tokens: u64,
    pub local: bool,
    pub models: Vec<ThreadModelUsage>,
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub subagent_runs: u64,
    pub subagent_cost_usd: f64,
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub subagent_tokens: u64,
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub family_threads: u64,
    pub family_cost_usd: f64,
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub family_tokens: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct ThreadModelUsage {
    pub model: String,
    pub cost_usd: f64,
    pub tokens: TokenCounts,
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub total_tokens: u64,
    pub cost_source: CostSource,
    pub local: bool,
}

/// Pricing catalog + user overrides/aliases returned by `/api/usage/prices`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct UsagePricesView {
    pub snapshot: String,
    pub editable: bool,
    pub bundled: BTreeMap<String, ModelPrice>,
    pub overrides: PriceOverrides,
    pub unpriced: Vec<UnpricedModel>,
}

const CHATS_ID: &str = "chats";
const CHATS_NAME: &str = "Chats";
const UNKNOWN_MODEL: &str = "unknown";

/// Canonicalizes raw agent names recorded in logs so CLI and ACP runs group together.
pub fn canonical_agent(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "claude" | "claude-code" | "claude-acp" => "claude-code".to_owned(),
        "codex" | "codex-cli" | "codex-acp" | "qudiks" => "codex".to_owned(),
        "antigravity" | "antigravity-cli" | "agy" | "agy-acp" => "antigravity-cli".to_owned(),
        "gemini" | "gemini-cli" => "gemini-cli".to_owned(),
        "opencode" | "open-code" => "opencode".to_owned(),
        "copilot" | "copilot-cli" | "github-copilot" => "copilot-cli".to_owned(),
        "local" | "silt-local" => "local".to_owned(),
        other if !other.is_empty() => other.to_owned(),
        _ => "unknown".to_owned(),
    }
}

pub fn aggregate(records: &[UsageRecord], query: &Query, prices: &PriceBook) -> UsageOverview {
    let mut avail_projects: BTreeMap<String, UsageProjectOption> = BTreeMap::new();
    let mut avail_agents: BTreeSet<String> = BTreeSet::new();

    // First pass: time window + subagents filter -> discover available projects & agents.
    let in_window: Vec<&UsageRecord> = records
        .iter()
        .filter(|r| {
            if !query.include_subagents && r.is_subagent {
                return false;
            }
            if r.time_ms > query.until_ms {
                return false;
            }
            if let Some(since) = query.since_ms
                && r.time_ms < since
            {
                return false;
            }
            true
        })
        .collect();

    for r in &in_window {
        avail_agents.insert(canonical_agent(&r.agent));
        let (pid, pname, ws) = project_identity(r);
        avail_projects.entry(pid.clone()).or_insert(UsageProjectOption { id: pid, name: pname, workspace: ws });
    }

    // Apply project & agent filters.
    let filtered: Vec<&UsageRecord> = in_window
        .into_iter()
        .filter(|r| {
            if let Some(ref agent_filter) = query.agent
                && canonical_agent(&r.agent) != canonical_agent(agent_filter)
            {
                return false;
            }
            if let Some(ref proj_filter) = query.project {
                let (pid, pname, _) = project_identity(r);
                if pid != *proj_filter && pname != *proj_filter {
                    return false;
                }
            }
            true
        })
        .collect();

    let mut total_cost = CostBreakdown::default();
    let mut total_savings = 0.0_f64;
    let mut total_tokens = TokenCounts::default();
    let mut unpriced_tokens = 0_u64;
    let mut unpriced_by_model: BTreeMap<String, u64> = BTreeMap::new();
    let mut seen_threads: HashSet<&str> = HashSet::new();
    let mut total_turns = 0_u64;

    struct AgentAcc {
        cost: f64,
        tokens: TokenCounts,
        threads: HashSet<String>,
        turns: u64,
        local: bool,
    }
    let mut agents: BTreeMap<String, AgentAcc> = BTreeMap::new();

    struct ProjectAcc {
        name: String,
        workspace: Option<String>,
        is_chat: bool,
        agents: BTreeSet<String>,
        cost: f64,
        tokens: TokenCounts,
        threads: HashSet<String>,
    }
    let mut projects: BTreeMap<String, ProjectAcc> = BTreeMap::new();

    struct ModelAcc {
        agent: String,
        cost: CostBreakdown,
        cache_savings: f64,
        tokens: TokenCounts,
        threads: HashSet<String>,
        turns: u64,
        source: CostSource,
        local: bool,
        projects: BTreeMap<String, ModelProjectShare>,
    }
    let mut models: BTreeMap<(String, String), ModelAcc> = BTreeMap::new();

    struct ThreadAcc {
        title: Option<String>,
        project: String,
        agent: String,
        models: BTreeSet<String>,
        cost: f64,
        tokens: TokenCounts,
        turns: u64,
        subagent_runs: u64,
        local: bool,
    }
    let mut threads: HashMap<String, ThreadAcc> = HashMap::new();

    let mut buckets: BTreeMap<String, UsageBucket> = init_buckets(query);

    for r in filtered {
        let agent = canonical_agent(&r.agent);
        let is_local = r.local || agent == "local";
        let model_display =
            r.model.as_deref().map(str::trim).filter(|m| !m.is_empty()).map_or_else(|| UNKNOWN_MODEL.to_owned(), str::to_owned);
        let priced = prices.price(r.tokens, r.model.as_deref(), r.reported_cost_usd, is_local);
        let rec_tokens = r.tokens.total();

        total_cost.add_assign(priced.cost);
        total_savings += priced.cache_savings_usd;
        total_tokens.add_assign(r.tokens);
        seen_threads.insert(&r.thread_id);
        total_turns += 1;

        if priced.source == CostSource::Unpriced && rec_tokens > 0 {
            unpriced_tokens = unpriced_tokens.saturating_add(rec_tokens);
            let key =
                if model_display == UNKNOWN_MODEL { format!("{agent}:unknown") } else { normalize_model_key(&model_display) };
            *unpriced_by_model.entry(key).or_default() += rec_tokens;
        }

        // Agent rollup
        let a = agents.entry(agent.clone()).or_insert_with(|| AgentAcc {
            cost: 0.0,
            tokens: TokenCounts::default(),
            threads: HashSet::new(),
            turns: 0,
            local: is_local,
        });
        a.cost += priced.cost.total;
        a.tokens.add_assign(r.tokens);
        a.threads.insert(r.thread_id.clone());
        a.turns += 1;
        a.local &= is_local;

        // Project rollup
        let (pid, pname, ws) = project_identity(r);
        let is_chat = pid == CHATS_ID;
        let p = projects.entry(pid.clone()).or_insert_with(|| ProjectAcc {
            name: pname.clone(),
            workspace: ws.clone(),
            is_chat,
            agents: BTreeSet::new(),
            cost: 0.0,
            tokens: TokenCounts::default(),
            threads: HashSet::new(),
        });
        p.agents.insert(agent.clone());
        p.cost += priced.cost.total;
        p.tokens.add_assign(r.tokens);
        p.threads.insert(r.thread_id.clone());

        // Model rollup (grouped by normalized model name + agent)
        let m_key = (model_display.clone(), agent.clone());
        let m = models.entry(m_key).or_insert_with(|| ModelAcc {
            agent: agent.clone(),
            cost: CostBreakdown::default(),
            cache_savings: 0.0,
            tokens: TokenCounts::default(),
            threads: HashSet::new(),
            turns: 0,
            source: priced.source,
            local: is_local,
            projects: BTreeMap::new(),
        });
        m.cost.add_assign(priced.cost);
        m.cache_savings += priced.cache_savings_usd;
        m.tokens.add_assign(r.tokens);
        m.threads.insert(r.thread_id.clone());
        m.turns += 1;
        if m.source == CostSource::Unpriced && priced.source != CostSource::Unpriced {
            m.source = priced.source;
        }
        m.local &= is_local;
        let mp = m.projects.entry(pid.clone()).or_insert_with(|| ModelProjectShare {
            id: pid.clone(),
            name: pname.clone(),
            workspace: ws.clone(),
            is_chat,
            cost_usd: 0.0,
            total_tokens: 0,
        });
        mp.cost_usd += priced.cost.total;
        mp.total_tokens = mp.total_tokens.saturating_add(rec_tokens);

        // Thread rollup
        let t = threads.entry(r.thread_id.clone()).or_insert_with(|| ThreadAcc {
            title: r.thread_title.clone(),
            project: pname.clone(),
            agent: agent.clone(),
            models: BTreeSet::new(),
            cost: 0.0,
            tokens: TokenCounts::default(),
            turns: 0,
            subagent_runs: 0,
            local: is_local,
        });
        if t.title.is_none() {
            t.title.clone_from(&r.thread_title);
        }
        if model_display != UNKNOWN_MODEL {
            t.models.insert(model_display);
        }
        t.cost += priced.cost.total;
        t.tokens.add_assign(r.tokens);
        if r.is_subagent {
            t.subagent_runs += 1;
        } else {
            t.turns += 1;
        }
        t.local &= is_local;

        // Time bucket rollup
        let (bkey, blabel) = bucket_key_label(r.time_ms, query.tz_offset_minutes, query.resolution);
        let bucket = buckets.entry(bkey.clone()).or_insert_with(|| UsageBucket {
            key: bkey,
            label: blabel,
            total_cost_usd: 0.0,
            total_tokens: 0,
            cost_by_agent: BTreeMap::new(),
            tokens_by_agent: BTreeMap::new(),
            cost_by_project: BTreeMap::new(),
            tokens_by_project: BTreeMap::new(),
        });
        bucket.total_cost_usd += priced.cost.total;
        bucket.total_tokens = bucket.total_tokens.saturating_add(rec_tokens);
        *bucket.cost_by_agent.entry(agent.clone()).or_default() += priced.cost.total;
        *bucket.tokens_by_agent.entry(agent).or_default() += rec_tokens;
        *bucket.cost_by_project.entry(pname.clone()).or_default() += priced.cost.total;
        *bucket.tokens_by_project.entry(pname).or_default() += rec_tokens;
    }

    let mut agent_rows: Vec<AgentUsageRow> = agents
        .into_iter()
        .map(|(agent, acc)| AgentUsageRow {
            agent,
            cost_usd: round_usd(acc.cost),
            total_tokens: acc.tokens.total(),
            tokens: acc.tokens,
            threads: acc.threads.len() as u64,
            turns: acc.turns,
            local: acc.local,
        })
        .collect();
    agent_rows.sort_by(|a, b| cmp_cost_then_tokens(b.cost_usd, b.total_tokens, a.cost_usd, a.total_tokens));

    let mut project_rows: Vec<ProjectUsageRow> = projects
        .into_iter()
        .map(|(id, acc)| ProjectUsageRow {
            id,
            name: acc.name,
            workspace: acc.workspace,
            is_chat: acc.is_chat,
            agents: acc.agents.into_iter().collect(),
            cost_usd: round_usd(acc.cost),
            total_tokens: acc.tokens.total(),
            tokens: acc.tokens,
            threads: acc.threads.len() as u64,
        })
        .collect();
    project_rows.sort_by(|a, b| cmp_cost_then_tokens(b.cost_usd, b.total_tokens, a.cost_usd, a.total_tokens));

    let mut model_rows: Vec<ModelUsageRow> = models
        .into_iter()
        .map(|((model, _), acc)| {
            let mut mprojects: Vec<ModelProjectShare> = acc
                .projects
                .into_values()
                .map(|mut p| {
                    p.cost_usd = round_usd(p.cost_usd);
                    p
                })
                .collect();
            mprojects.sort_by(|a, b| cmp_cost_then_tokens(b.cost_usd, b.total_tokens, a.cost_usd, a.total_tokens));
            ModelUsageRow {
                model,
                agent: acc.agent,
                cost_usd: round_usd(acc.cost.total),
                cost_by_type: round_breakdown(acc.cost),
                cache_savings_usd: round_usd(acc.cache_savings),
                total_tokens: acc.tokens.total(),
                tokens: acc.tokens,
                threads: acc.threads.len() as u64,
                turns: acc.turns,
                cost_source: acc.source,
                local: acc.local,
                projects: mprojects,
            }
        })
        .collect();
    model_rows.sort_by(|a, b| cmp_cost_then_tokens(b.cost_usd, b.total_tokens, a.cost_usd, a.total_tokens));

    let mut thread_rows: Vec<ThreadUsageRow> = threads
        .into_iter()
        .map(|(id, acc)| ThreadUsageRow {
            id,
            title: acc.title,
            project: acc.project,
            agent: acc.agent,
            models: acc.models.into_iter().collect(),
            cost_usd: round_usd(acc.cost),
            total_tokens: acc.tokens.total(),
            tokens: acc.tokens,
            turns: acc.turns.max(1),
            subagent_runs: acc.subagent_runs,
            local: acc.local,
        })
        .collect();
    thread_rows.sort_by(|a, b| cmp_cost_then_tokens(b.cost_usd, b.total_tokens, a.cost_usd, a.total_tokens));
    thread_rows.truncate(50);

    let mut unpriced_models: Vec<UnpricedModel> =
        unpriced_by_model.into_iter().map(|(model, tokens)| UnpricedModel { model, tokens }).collect();
    unpriced_models.sort_by_key(|a| std::cmp::Reverse(a.tokens));

    let series: Vec<UsageBucket> = buckets
        .into_values()
        .map(|mut b| {
            b.total_cost_usd = round_usd(b.total_cost_usd);
            for v in b.cost_by_agent.values_mut() {
                *v = round_usd(*v);
            }
            for v in b.cost_by_project.values_mut() {
                *v = round_usd(*v);
            }
            b
        })
        .collect();

    UsageOverview {
        total_cost_usd: round_usd(total_cost.total),
        cost_by_type: round_breakdown(total_cost),
        cache_savings_usd: round_usd(total_savings),
        total_tokens: total_tokens.total(),
        tokens: total_tokens,
        unpriced_tokens,
        unpriced_models,
        threads: seen_threads.len() as u64,
        turns: total_turns,
        resolution: query.resolution,
        series,
        agents: agent_rows,
        projects: project_rows,
        models: model_rows,
        top_threads: thread_rows,
        available_projects: avail_projects.into_values().collect(),
        available_agents: avail_agents.into_iter().collect(),
        price_snapshot: prices.snapshot().to_owned(),
        bundled_model_count: prices.bundled().len() as u64,
        indexing: query.indexing,
        indexing_behind: query.indexing_behind,
    }
}

/// Summarizes token usage and estimated API cost for a single thread and its family.
pub fn summarize_thread(records: &[UsageRecord], thread_id: &str, family_id: &str, prices: &PriceBook) -> ThreadUsageView {
    let mut cost = CostBreakdown::default();
    let mut savings = 0.0_f64;
    let mut tokens = TokenCounts::default();
    let mut unpriced_tokens = 0_u64;
    let mut all_local = true;
    let mut saw_any = false;
    let mut subagent_runs = 0_u64;
    let mut subagent_cost = 0.0_f64;
    let mut subagent_tokens = 0_u64;
    let mut family_threads: HashSet<&str> = HashSet::new();
    let mut family_cost = 0.0_f64;
    let mut family_tokens = 0_u64;

    struct ModelAcc {
        cost: f64,
        tokens: TokenCounts,
        source: CostSource,
        local: bool,
    }
    let mut models: BTreeMap<String, ModelAcc> = BTreeMap::new();

    for r in records {
        if r.family_id != family_id && r.thread_id != thread_id {
            continue;
        }
        let agent = canonical_agent(&r.agent);
        let is_local = r.local || agent == "local";
        let priced = prices.price(r.tokens, r.model.as_deref(), r.reported_cost_usd, is_local);
        let rec_tokens = r.tokens.total();

        family_threads.insert(&r.thread_id);
        family_cost += priced.cost.total;
        family_tokens = family_tokens.saturating_add(rec_tokens);

        if r.thread_id != thread_id {
            continue;
        }
        saw_any = true;
        all_local &= is_local;
        cost.add_assign(priced.cost);
        savings += priced.cache_savings_usd;
        tokens.add_assign(r.tokens);
        if priced.source == CostSource::Unpriced {
            unpriced_tokens = unpriced_tokens.saturating_add(rec_tokens);
        }
        if r.is_subagent {
            subagent_runs += 1;
            subagent_cost += priced.cost.total;
            subagent_tokens = subagent_tokens.saturating_add(rec_tokens);
        }
        let model_name =
            r.model.as_deref().map(str::trim).filter(|m| !m.is_empty()).map_or_else(|| UNKNOWN_MODEL.to_owned(), str::to_owned);
        let m = models.entry(model_name).or_insert_with(|| ModelAcc {
            cost: 0.0,
            tokens: TokenCounts::default(),
            source: priced.source,
            local: is_local,
        });
        m.cost += priced.cost.total;
        m.tokens.add_assign(r.tokens);
        if m.source == CostSource::Unpriced && priced.source != CostSource::Unpriced {
            m.source = priced.source;
        }
        m.local &= is_local;
    }

    let mut model_list: Vec<ThreadModelUsage> = models
        .into_iter()
        .map(|(model, acc)| ThreadModelUsage {
            model,
            cost_usd: round_usd(acc.cost),
            total_tokens: acc.tokens.total(),
            tokens: acc.tokens,
            cost_source: acc.source,
            local: acc.local,
        })
        .collect();
    model_list.sort_by(|a, b| cmp_cost_then_tokens(b.cost_usd, b.total_tokens, a.cost_usd, a.total_tokens));

    ThreadUsageView {
        thread_id: thread_id.to_owned(),
        family_id: family_id.to_owned(),
        cost_usd: round_usd(cost.total),
        cost_by_type: round_breakdown(cost),
        cache_savings_usd: round_usd(savings),
        total_tokens: tokens.total(),
        tokens,
        unpriced_tokens,
        local: saw_any && all_local,
        models: model_list,
        subagent_runs,
        subagent_cost_usd: round_usd(subagent_cost),
        subagent_tokens,
        family_threads: family_threads.len() as u64,
        family_cost_usd: round_usd(family_cost),
        family_tokens,
    }
}

/// Lists unpriced models across a slice of records for `/api/usage/prices`.
pub fn unpriced_models(records: &[UsageRecord], prices: &PriceBook) -> Vec<UnpricedModel> {
    let mut by_model: BTreeMap<String, u64> = BTreeMap::new();
    for r in records {
        let agent = canonical_agent(&r.agent);
        let is_local = r.local || agent == "local";
        let priced = prices.price(r.tokens, r.model.as_deref(), r.reported_cost_usd, is_local);
        let total = r.tokens.total();
        if priced.source == CostSource::Unpriced && total > 0 {
            let key = r
                .model
                .as_deref()
                .map(normalize_model_key)
                .filter(|m| !m.is_empty())
                .unwrap_or_else(|| format!("{agent}:unknown"));
            *by_model.entry(key).or_default() += total;
        }
    }
    let mut list: Vec<UnpricedModel> = by_model.into_iter().map(|(model, tokens)| UnpricedModel { model, tokens }).collect();
    list.sort_by_key(|a| std::cmp::Reverse(a.tokens));
    list
}

fn project_identity(r: &UsageRecord) -> (String, String, Option<String>) {
    match (&r.project_id, &r.project_name) {
        (Some(id), Some(name)) if !id.is_empty() && !name.is_empty() => (id.clone(), name.clone(), r.workspace_name.clone()),
        (Some(id), None) if !id.is_empty() => (id.clone(), id.clone(), r.workspace_name.clone()),
        (None, Some(name)) if !name.is_empty() => (name.clone(), name.clone(), r.workspace_name.clone()),
        _ => (CHATS_ID.to_owned(), CHATS_NAME.to_owned(), r.workspace_name.clone()),
    }
}

fn cmp_cost_then_tokens(cost_a: f64, tok_a: u64, cost_b: f64, tok_b: u64) -> std::cmp::Ordering {
    cost_a.total_cmp(&cost_b).then_with(|| tok_a.cmp(&tok_b))
}

fn round_usd(v: f64) -> f64 {
    (v * 10_000.0).round() / 10_000.0
}

fn round_breakdown(c: CostBreakdown) -> CostBreakdown {
    CostBreakdown {
        input: round_usd(c.input),
        cache_read: round_usd(c.cache_read),
        cache_write: round_usd(c.cache_write),
        output: round_usd(c.output),
        total: round_usd(c.total),
    }
}

/// Pre-populates empty buckets across a bounded window so charts render continuous timelines.
fn init_buckets(query: &Query) -> BTreeMap<String, UsageBucket> {
    let mut map = BTreeMap::new();
    let Some(since) = query.since_ms else {
        return map;
    };
    let step_ms = match query.resolution {
        Resolution::Hour => 3_600_000_i64,
        Resolution::Day => 86_400_000_i64,
    };
    let mut t = since;
    let mut guard = 0_usize;
    while t <= query.until_ms && guard < 400 {
        let (key, label) = bucket_key_label(t, query.tz_offset_minutes, query.resolution);
        map.entry(key.clone()).or_insert_with(|| UsageBucket {
            key,
            label,
            total_cost_usd: 0.0,
            total_tokens: 0,
            cost_by_agent: BTreeMap::new(),
            tokens_by_agent: BTreeMap::new(),
            cost_by_project: BTreeMap::new(),
            tokens_by_project: BTreeMap::new(),
        });
        t = t.saturating_add(step_ms);
        guard += 1;
    }
    let (end_key, end_label) = bucket_key_label(query.until_ms, query.tz_offset_minutes, query.resolution);
    map.entry(end_key.clone()).or_insert_with(|| UsageBucket {
        key: end_key,
        label: end_label,
        total_cost_usd: 0.0,
        total_tokens: 0,
        cost_by_agent: BTreeMap::new(),
        tokens_by_agent: BTreeMap::new(),
        cost_by_project: BTreeMap::new(),
        tokens_by_project: BTreeMap::new(),
    });
    map
}

const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

fn bucket_key_label(time_ms: i64, tz_offset_minutes: i32, resolution: Resolution) -> (String, String) {
    let local_secs = time_ms.div_euclid(1000).saturating_add(i64::from(tz_offset_minutes) * 60);
    let days = local_secs.div_euclid(86_400);
    let secs_of_day = local_secs.rem_euclid(86_400);
    let hour = secs_of_day / 3600;
    let (year, month, day) = civil_from_days(days);
    match resolution {
        Resolution::Day => {
            let key = format!("{year:04}-{month:02}-{day:02}");
            let label = format!("{} {day}", MONTHS[(month - 1) as usize]);
            (key, label)
        }
        Resolution::Hour => {
            let key = format!("{year:04}-{month:02}-{day:02}T{hour:02}");
            let label = format!("{hour:02}:00");
            (key, label)
        }
    }
}

/// Howard Hinnant's civil-from-days algorithm (days since 1970-01-01 -> Y, M, D).
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    (year, m as u32, d as u32)
}
