//! Pure token usage accounting, bundled offline API pricing, and multi-dimensional
//! aggregation across agents, projects, workspaces, models, threads, and time (ADR 0223).

pub mod aggregate;
pub mod catalog;
pub mod pricing;

pub use aggregate::{
    AgentUsageRow, ModelProjectShare, ModelUsageRow, ProjectUsageRow, Query, Resolution, ThreadModelUsage, ThreadUsageRow,
    ThreadUsageView, UnpricedModel, UsageBucket, UsageOverview, UsagePricesView, UsageProjectOption, UsageRecord, aggregate,
    canonical_agent, summarize_thread, unpriced_models,
};
pub use pricing::{
    CostBreakdown, CostSource, ModelPrice, PriceBook, PriceOverride, PriceOverrides, PricedUsage, TokenCounts,
    normalize_model_key,
};

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;

    #[test]
    fn normalizes_prefixes_dates_and_variants() {
        let book = PriceBook::default();
        for variant in [
            "claude-opus-4-6",
            "anthropic/claude-opus-4-6",
            "claude-opus-4-6[1m]",
            "claude-opus-4-6-20260205",
            "us.anthropic.claude-opus-4-6-20260205-v1:0",
            "claude-4.6-opus",
        ] {
            let (price, source, key) = book.lookup(variant).unwrap_or_else(|| panic!("expected price for {variant}"));
            assert_eq!(source, CostSource::Bundled);
            assert_eq!(key, "claude-opus-4-6");
            assert!((price.input - 5.0).abs() < 1e-9);
            assert!((price.output - 25.0).abs() < 1e-9);
        }
        assert!(book.lookup("openai/gpt-5.4-codex-2026-03-01").is_some());
        assert!(book.lookup("google/gemini-3.1-pro").is_some());
        for agy in ["gemini-4-hydrogen-tiered-high", "gemini-4-neon-high", "gemini-4-carbon-tiered"] {
            assert!(book.lookup(agy).is_some(), "{agy}");
        }
        assert_eq!(book.lookup("gemini-4-hydrogen-tiered-high").map(|(_, _, key)| key).as_deref(), Some("gemini-4-hydrogen"));
    }

    #[test]
    fn prices_cache_tiers_savings_and_high_context() {
        let book = PriceBook::default();
        let tokens = TokenCounts {
            input: 100_000,
            cache_read: 50_000,
            cache_write: 20_000,
            cache_write_1h: 10_000,
            output: 10_000,
            reasoning: 4_000,
        };
        let priced = book.price(tokens, Some("claude-opus-4-6"), None, false);
        assert_eq!(priced.source, CostSource::Bundled);
        // prompt_total = 180k <= 200k -> standard tier:
        // input: 0.1 * 5 = 0.50, cache_read: 0.05 * 0.50 = 0.025
        // cache_write: 0.02 * 6.25 + 0.01 * 10 = 0.125 + 0.10 = 0.225
        // output: 0.01 * 25 = 0.25 -> total = 1.00
        assert!((priced.cost.input - 0.50).abs() < 1e-6);
        assert!((priced.cost.cache_read - 0.025).abs() < 1e-6);
        assert!((priced.cost.cache_write - 0.225).abs() < 1e-6);
        assert!((priced.cost.output - 0.25).abs() < 1e-6);
        assert!((priced.cost.total - 1.00).abs() < 1e-6);
        // cache_savings = 0.05 * (5.0 - 0.5) = 0.225
        assert!((priced.cache_savings_usd - 0.225).abs() < 1e-6);

        let big = TokenCounts { input: 250_000, output: 10_000, ..Default::default() };
        let flat = book.price(big, Some("claude-opus-4-6"), None, false);
        assert!((flat.cost.input - 1.25).abs() < 1e-6, "Opus 4.6 prices its whole 1M window alike");
        let tiered = book.price(big, Some("claude-sonnet-4-5"), None, false);
        assert!((tiered.cost.input - 1.50).abs() < 1e-6);
        assert!((tiered.cost.output - 0.225).abs() < 1e-6);
    }

    #[test]
    fn a_fetched_price_list_comes_before_the_bundled_one_and_overrides_before_both() {
        let fetched = catalog::from_litellm(
            &serde_json::json!({
                "claude-opus-5-5": {"litellm_provider": "anthropic", "mode": "chat", "input_cost_per_token": 3e-06, "output_cost_per_token": 1.5e-05},
                "gpt-7": {"litellm_provider": "openai", "mode": "chat", "input_cost_per_token": 1e-06, "output_cost_per_token": 2e-06}
            })
            .to_string(),
        )
        .expect("reads");
        let mut overrides = PriceOverrides::default();
        overrides
            .overrides
            .insert("gpt-7".into(), PriceOverride { input: 9.0, cache_read: None, cache_write: None, output: 9.0 });
        let book = PriceBook::new(overrides).with_fetched(fetched);
        let source = |model: &str| book.lookup(model).map(|(price, source, _)| (source, price.input));
        assert_eq!(source("claude-opus-5-5"), Some((CostSource::Fetched, 3.0)));
        assert_eq!(source("Opus 5.5"), Some((CostSource::Fetched, 3.0)));
        assert_eq!(source("claude-sonnet-5-5"), Some((CostSource::Bundled, 2.0)), "what it lacks is still priced");
        assert_eq!(source("gpt-7"), Some((CostSource::Override, 9.0)));
    }

    #[test]
    fn long_context_rates_start_where_each_model_says() {
        let book = PriceBook::default();
        let short = TokenCounts { input: 100_000, output: 1_000_000, ..Default::default() };
        let long = TokenCounts { input: 100_001, output: 1_000_000, ..Default::default() };
        let haiku = |tokens| book.price(tokens, Some("claude-haiku-5-5"), None, false).cost;
        assert!((haiku(short).output - 0.50).abs() < 1e-6);
        assert!((haiku(long).output - 2.50).abs() < 1e-6, "Haiku 5.5's higher rates start past 100K");

        let gpt = |input| book.price(TokenCounts { input, ..Default::default() }, Some("gpt-6.2-sol"), None, false).cost;
        assert!((gpt(250_000).input - 0.50).abs() < 1e-6);
        assert!((gpt(300_000).input - 1.20).abs() < 1e-6, "GPT-6's higher rates start past 272K");
    }

    #[test]
    fn current_models_are_priced_under_the_names_agents_give_them() {
        let book = PriceBook::default();
        for (raw, key) in [
            ("claude-opus-5-5", "claude-opus-5-5"),
            ("claude-opus-5-5[1m]", "claude-opus-5-5"),
            ("claude-opus-5.5", "claude-opus-5-5"),
            ("Opus 5.5", "claude-opus-5-5"),
            ("Claude Sonnet 5.5", "claude-sonnet-5-5"),
            ("Fable 5.2", "claude-fable-5-2"),
            ("claude-sonnet-5", "claude-sonnet-5"),
            ("claude-haiku-4.5", "claude-haiku-4-5"),
            ("gemini-4-neon", "gemini-4-neon"),
            ("Gemini 4 Neon", "gemini-4-neon"),
            ("google/gemini-4-hydrogen", "gemini-4-hydrogen"),
            ("gpt-6.3-astra", "gpt-6.3-astra"),
            ("GPT-6.2 Sol", "gpt-6.2-sol"),
            ("gpt-5.4/xhigh", "gpt-5.4"),
            ("deepseek-v4-pro", "deepseek-v4-pro"),
        ] {
            let found = book.lookup(raw).map(|(_, _, key)| key);
            assert_eq!(found.as_deref(), Some(key), "{raw}");
        }
        for alias in ["opus", "default", "auto"] {
            assert!(book.lookup(alias).is_none(), "{alias} names no one model");
        }
    }

    #[test]
    fn local_models_are_zero_not_unpriced_and_overrides_and_aliases_work() {
        let mut overrides = PriceOverrides::default();
        overrides.overrides.insert(
            "glm-5.3-preview".into(),
            PriceOverride { input: 0.5, cache_read: Some(0.05), cache_write: None, output: 2.0 },
        );
        overrides.aliases.insert("my-custom-opus".into(), "claude-opus-4-6".into());
        // Cycle should never hang
        overrides.aliases.insert("loop-a".into(), "loop-b".into());
        overrides.aliases.insert("loop-b".into(), "loop-a".into());

        let book = PriceBook::new(overrides);
        let tok = TokenCounts { input: 100_000, output: 50_000, ..Default::default() };

        let local = book.price(tok, Some("qwen3-coder-30b-a3b"), None, true);
        assert_eq!(local.source, CostSource::Local);
        assert_eq!(local.cost.total, 0.0);

        let custom = book.price(tok, Some("glm-5.3-preview"), None, false);
        assert_eq!(custom.source, CostSource::Override);
        assert!((custom.cost.total - 0.15).abs() < 1e-6);

        let aliased = book.price(tok, Some("my-custom-opus"), None, false);
        assert_eq!(aliased.source, CostSource::Bundled);
        assert!((aliased.cost.total - 1.75).abs() < 1e-6);

        let looped = book.price(tok, Some("loop-a"), None, false);
        assert_eq!(looped.source, CostSource::Unpriced);
    }

    #[test]
    fn aggregates_agents_projects_models_threads_and_subagents() {
        let book = PriceBook::default();
        let day1 = 1_797_292_800_000_i64; // 2026-12-15T00:00:00Z
        let records = vec![
            UsageRecord {
                thread_id: "t1".into(),
                family_id: "f1".into(),
                thread_title: Some("Fix parser".into()),
                project_id: Some("p-silt".into()),
                project_name: Some("silt".into()),
                workspace_name: Some("Default".into()),
                agent: "claude-code".into(),
                model: Some("claude-opus-4-6".into()),
                is_subagent: false,
                time_ms: day1 + 3_600_000,
                tokens: TokenCounts { input: 100_000, cache_read: 900_000, output: 20_000, ..Default::default() },
                reported_cost_usd: None,
                local: false,
            },
            UsageRecord {
                thread_id: "t1".into(),
                family_id: "f1".into(),
                thread_title: Some("Fix parser".into()),
                project_id: Some("p-silt".into()),
                project_name: Some("silt".into()),
                workspace_name: Some("Default".into()),
                agent: "claude-code".into(),
                model: Some("claude-sonnet-4-6".into()),
                is_subagent: true,
                time_ms: day1 + 7_200_000,
                tokens: TokenCounts { input: 50_000, output: 10_000, ..Default::default() },
                reported_cost_usd: None,
                local: false,
            },
            UsageRecord {
                thread_id: "t2".into(),
                family_id: "f2".into(),
                thread_title: Some("Quick question".into()),
                project_id: None,
                project_name: None,
                workspace_name: Some("Default".into()),
                agent: "local".into(),
                model: Some("qwen3-coder-30b".into()),
                is_subagent: false,
                time_ms: day1 + 10_800_000,
                tokens: TokenCounts { input: 200_000, output: 20_000, ..Default::default() },
                reported_cost_usd: None,
                local: true,
            },
        ];

        let q = Query {
            since_ms: Some(day1 - 86_400_000),
            until_ms: day1 + 86_400_000,
            tz_offset_minutes: 0,
            resolution: Resolution::Day,
            project: None,
            agent: None,
            include_subagents: true,
            indexing: false,
            indexing_behind: 0,
        };
        let out = aggregate(&records, &q, &book);
        assert_eq!(out.threads, 2);
        assert_eq!(out.agents.len(), 2);
        assert_eq!(out.projects.len(), 2);
        assert_eq!(out.models.len(), 3);
        assert_eq!(out.unpriced_tokens, 0);
        assert!(out.cache_savings_usd > 0.0);

        // Excluding subagents drops the sonnet subagent record
        let q_no_sub = Query { include_subagents: false, ..q };
        let out_no_sub = aggregate(&records, &q_no_sub, &book);
        assert_eq!(out_no_sub.models.len(), 2);
        assert!(out_no_sub.total_cost_usd < out.total_cost_usd);

        // Thread summary includes subagent breakdown and family rollup
        let summary = summarize_thread(&records, "t1", "f1", &book);
        assert_eq!(summary.subagent_runs, 1);
        assert_eq!(summary.family_threads, 1);
        assert_eq!(summary.models.len(), 2);
        let _ = BTreeMap::<String, f64>::new();
    }
}
