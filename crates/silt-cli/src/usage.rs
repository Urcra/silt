//! `silt usage` command and per-thread usage footer for `silt show` (ADR 0223).

use std::fmt::Write as _;
use std::time::{SystemTime, UNIX_EPOCH};

use clap::ValueEnum;
use exn::Exn;
use silt_daemon::protocol::{CostSource, Request, Resolution, ThreadUsageView, UsageOverview};

use crate::CliError;
use crate::commands::{call, ensure_daemon, fail};

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum UsageBy {
    Models,
    Projects,
    Agents,
    Threads,
    Day,
}

#[derive(Debug, Clone)]
pub struct UsageArgs {
    pub days: String,
    pub by: UsageBy,
    pub project: Option<String>,
    pub agent: Option<String>,
    pub no_subagents: bool,
    pub json: bool,
}

fn now_ms() -> i64 {
    i64::try_from(SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis()).unwrap_or(i64::MAX)
}

/// Parses `--days`: `"all"` -> `None`, `"24h"` -> `Some(1)`, or positive days (e.g. `"7"`, `"30d"`).
pub(crate) fn parse_days(raw: &str) -> Result<Option<u64>, String> {
    let trimmed = raw.trim().to_ascii_lowercase();
    if trimmed.is_empty() || trimmed == "all" {
        return Ok(None);
    }
    if trimmed == "24h" {
        return Ok(Some(1));
    }
    let digits = trimmed.strip_suffix('d').unwrap_or(&trimmed);
    let days: u64 = digits.parse().map_err(|_| format!("invalid --days value '{raw}': expected a number of days or 'all'"))?;
    if days == 0 {
        return Err("--days must be at least 1, or 'all'".into());
    }
    Ok(Some(days))
}

pub fn run(args: UsageArgs) -> Result<(), Exn<CliError>> {
    let days = parse_days(&args.days).map_err(|msg| fail(&msg))?;
    ensure_daemon()?;
    let now = now_ms();
    let since_ms = days.map(|d| now.saturating_sub(i64::try_from(d.saturating_mul(86_400_000)).unwrap_or(i64::MAX)));
    let resolution = if days == Some(1) { Resolution::Hour } else { Resolution::Day };
    let overview: UsageOverview = call(&Request::UsageOverview {
        since_ms,
        until_ms: Some(now),
        tz_offset_minutes: 0,
        resolution,
        workspace: None,
        project: args.project,
        agent: args.agent,
        include_subagents: !args.no_subagents,
    })?;
    if args.json {
        let json = serde_json::to_string_pretty(&overview).map_err(|error| fail(error.to_string()))?;
        println!("{json}");
        return Ok(());
    }
    let window = match days {
        None => "all time".to_owned(),
        Some(1) => "last 24h".to_owned(),
        Some(n) => format!("last {n}d"),
    };
    print!("{}", crate::render::safe(&render_overview(&overview, &window, args.by)));
    Ok(())
}

pub(crate) fn fmt_usd(value: f64) -> String {
    if !value.is_finite() || value <= 0.0 {
        return "$0.00".into();
    }
    if value < 0.01 {
        return "<$0.01".into();
    }
    format!("${value:.2}")
}

pub(crate) fn fmt_tokens(value: u64) -> String {
    if value >= 1_000_000_000 {
        format!("{:.2}B", value as f64 / 1e9)
    } else if value >= 1_000_000 {
        format!("{:.1}M", value as f64 / 1e6)
    } else if value >= 1_000 {
        format!("{:.1}k", value as f64 / 1e3)
    } else {
        value.to_string()
    }
}

fn cache_hit_pct(input: u64, cache_read: u64, cache_write: u64) -> f64 {
    let prompt = input.saturating_add(cache_read).saturating_add(cache_write);
    if prompt == 0 { 0.0 } else { (cache_read as f64 / prompt as f64) * 100.0 }
}

pub(crate) fn render_overview(overview: &UsageOverview, window: &str, by: UsageBy) -> String {
    let mut out = String::new();
    if overview.total_tokens == 0 {
        let _ = writeln!(out, "No token usage recorded ({window}).");
        return out;
    }
    let cache_write = overview.tokens.cache_write.saturating_add(overview.tokens.cache_write_1h);
    let hit = cache_hit_pct(overview.tokens.input, overview.tokens.cache_read, cache_write);
    let _ = writeln!(
        out,
        "Usage ({window}) · {} API estimate · {} tokens · {} {} · {} {}",
        fmt_usd(overview.total_cost_usd),
        fmt_tokens(overview.total_tokens),
        overview.threads,
        if overview.threads == 1 { "thread" } else { "threads" },
        overview.turns,
        if overview.turns == 1 { "turn" } else { "turns" },
    );
    let thinking = if overview.tokens.reasoning > 0 {
        format!(" ({} thinking)", fmt_tokens(overview.tokens.reasoning))
    } else {
        String::new()
    };
    let savings = if overview.cache_savings_usd > 0.0 {
        format!(" · Cache savings: {}", fmt_usd(overview.cache_savings_usd))
    } else {
        String::new()
    };
    let _ = writeln!(
        out,
        "Input: {} · Cache read: {} ({hit:.1}% hit) · Cache write: {} · Output: {}{thinking}{savings}",
        fmt_tokens(overview.tokens.input),
        fmt_tokens(overview.tokens.cache_read),
        fmt_tokens(cache_write),
        fmt_tokens(overview.tokens.output),
    );
    let _ = writeln!(out);

    match by {
        UsageBy::Models => {
            let _ = writeln!(out, "{:<34} {:<14} {:>10} {:>10} {:>9}", "MODEL", "AGENT", "EST. COST", "TOKENS", "CACHE HIT");
            for m in &overview.models {
                let cw = m.tokens.cache_write.saturating_add(m.tokens.cache_write_1h);
                let m_hit = cache_hit_pct(m.tokens.input, m.tokens.cache_read, cw);
                let cost = if m.local {
                    "$0.00 (local)".into()
                } else if m.cost_source == CostSource::Unpriced {
                    "unpriced".into()
                } else {
                    fmt_usd(m.cost_usd)
                };
                let _ = writeln!(
                    out,
                    "{:<34} {:<14} {:>10} {:>10} {:>8.1}%",
                    clip(&m.model, 34),
                    clip(&m.agent, 14),
                    cost,
                    fmt_tokens(m.total_tokens),
                    m_hit
                );
            }
        }
        UsageBy::Projects => {
            let _ = writeln!(out, "{:<32} {:>8} {:>10} {:>10}", "PROJECT", "THREADS", "EST. COST", "TOKENS");
            for p in &overview.projects {
                let _ = writeln!(
                    out,
                    "{:<32} {:>8} {:>10} {:>10}",
                    clip(&p.name, 32),
                    p.threads,
                    fmt_usd(p.cost_usd),
                    fmt_tokens(p.total_tokens)
                );
            }
        }
        UsageBy::Agents => {
            let _ = writeln!(out, "{:<20} {:>8} {:>10} {:>10} {:>10}", "AGENT", "THREADS", "EST. COST", "CACHE READ", "TOKENS");
            for a in &overview.agents {
                let cost = if a.local { "$0.00".into() } else { fmt_usd(a.cost_usd) };
                let _ = writeln!(
                    out,
                    "{:<20} {:>8} {:>10} {:>10} {:>10}",
                    clip(&a.agent, 20),
                    a.threads,
                    cost,
                    fmt_tokens(a.tokens.cache_read),
                    fmt_tokens(a.total_tokens)
                );
            }
        }
        UsageBy::Threads => {
            let _ = writeln!(out, "{:<10} {:<32} {:<16} {:>10} {:>10}", "THREAD", "TITLE", "PROJECT", "EST. COST", "TOKENS");
            for t in &overview.top_threads {
                let short = &t.id[..t.id.len().min(8)];
                let title = t.title.as_deref().unwrap_or("(untitled)");
                let cost = if t.local { "$0.00".into() } else { fmt_usd(t.cost_usd) };
                let _ = writeln!(
                    out,
                    "{:<10} {:<32} {:<16} {:>10} {:>10}",
                    short,
                    clip(title, 32),
                    clip(&t.project, 16),
                    cost,
                    fmt_tokens(t.total_tokens)
                );
            }
        }
        UsageBy::Day => {
            let label = if overview.resolution == Resolution::Hour { "HOUR" } else { "DAY" };
            let _ = writeln!(out, "{:<14} {:>10} {:>10}", label, "EST. COST", "TOKENS");
            for bucket in overview.series.iter().rev().filter(|b| b.total_tokens > 0) {
                let _ = writeln!(
                    out,
                    "{:<14} {:>10} {:>10}",
                    bucket.label,
                    fmt_usd(bucket.total_cost_usd),
                    fmt_tokens(bucket.total_tokens)
                );
            }
        }
    }

    if overview.unpriced_tokens > 0 {
        let names: Vec<&str> = overview.unpriced_models.iter().map(|m| m.model.as_str()).collect();
        let _ = writeln!(
            out,
            "\nNote: {} unpriced tokens ({}). Configure custom rates or aliases in Settings > Usage > Prices.",
            fmt_tokens(overview.unpriced_tokens),
            names.join(", ")
        );
    }
    out
}

pub(crate) fn render_thread_usage(usage: &ThreadUsageView) -> String {
    if usage.total_tokens == 0 {
        return String::new();
    }
    let mut out = String::new();
    let cache_write = usage.tokens.cache_write.saturating_add(usage.tokens.cache_write_1h);
    let hit = cache_hit_pct(usage.tokens.input, usage.tokens.cache_read, cache_write);
    let cost = if usage.local {
        "$0.00 (local)".into()
    } else if usage.cost_usd == 0.0 && usage.unpriced_tokens > 0 {
        "unpriced".into()
    } else {
        format!("{} API est.", fmt_usd(usage.cost_usd))
    };
    let _ = writeln!(out, "\n── usage ──");
    let _ = write!(out, "Cost: {cost} · Tokens: {}", fmt_tokens(usage.total_tokens));
    if usage.tokens.cache_read > 0 {
        let _ = write!(out, " ({hit:.1}% cached)");
    }
    if usage.cache_savings_usd > 0.0 {
        let _ = write!(out, " · Cache savings: {}", fmt_usd(usage.cache_savings_usd));
    }
    let _ = writeln!(out);
    if !usage.models.is_empty() {
        let models: Vec<String> = usage
            .models
            .iter()
            .map(|m| {
                let c = if m.local {
                    "$0.00".into()
                } else if m.cost_source == CostSource::Unpriced {
                    "unpriced".into()
                } else {
                    fmt_usd(m.cost_usd)
                };
                format!("{} ({c}, {})", m.model, fmt_tokens(m.total_tokens))
            })
            .collect();
        let _ = writeln!(out, "Models: {}", models.join(", "));
    }
    if usage.subagent_runs > 0 {
        let _ = writeln!(
            out,
            "Subagents: {} {} · {} ({})",
            usage.subagent_runs,
            if usage.subagent_runs == 1 { "run" } else { "runs" },
            fmt_tokens(usage.subagent_tokens),
            fmt_usd(usage.subagent_cost_usd)
        );
    }
    if usage.family_threads > 1 {
        let _ = writeln!(
            out,
            "Family: {} threads · {} ({})",
            usage.family_threads,
            fmt_tokens(usage.family_tokens),
            fmt_usd(usage.family_cost_usd)
        );
    }
    out
}

fn clip(text: &str, max: usize) -> String {
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= max {
        text.to_owned()
    } else if max > 1 {
        let mut s: String = chars[..max - 1].iter().collect();
        s.push('…');
        s
    } else {
        "…".into()
    }
}

#[cfg(test)]
mod tests {
    use silt_usage::{PriceBook, PriceOverrides, Query, TokenCounts, UsageRecord, aggregate, summarize_thread};

    use super::*;

    #[test]
    fn parses_days_flag_variants() {
        assert_eq!(parse_days("30").expect("30"), Some(30));
        assert_eq!(parse_days("7d").expect("7d"), Some(7));
        assert_eq!(parse_days("24h").expect("24h"), Some(1));
        assert_eq!(parse_days("all").expect("all"), None);
        assert!(parse_days("0").is_err());
        assert!(parse_days("nope").is_err());
    }

    #[test]
    fn renders_overview_and_thread_usage_summary() {
        let records = vec![UsageRecord {
            thread_id: "019b1e7a0000".into(),
            family_id: "fam-1".into(),
            thread_title: Some("Add usage analytics".into()),
            project_id: Some("github.com/Urcra/silt".into()),
            project_name: Some("silt".into()),
            workspace_name: Some("Default".into()),
            agent: "claude-code".into(),
            model: Some("claude-opus-4-6".into()),
            is_subagent: false,
            time_ms: 1_775_000_000_000,
            tokens: TokenCounts {
                input: 100_000,
                cache_read: 900_000,
                cache_write: 50_000,
                cache_write_1h: 0,
                output: 20_000,
                reasoning: 5_000,
            },
            reported_cost_usd: None,
            local: false,
        }];
        let prices = PriceBook::new(PriceOverrides::default());
        let query = Query {
            since_ms: None,
            until_ms: 1_775_000_100_000,
            tz_offset_minutes: 0,
            resolution: Resolution::Day,
            project: None,
            agent: None,
            include_subagents: true,
            indexing: false,
            indexing_behind: 0,
        };
        let overview = aggregate(&records, &query, &prices);
        let rendered = render_overview(&overview, "last 30d", UsageBy::Models);
        assert!(rendered.contains("claude-opus-4-6"), "{rendered}");
        assert!(rendered.contains("Cache read:"), "{rendered}");
        assert!(rendered.contains("5.0k thinking"), "{rendered}");

        let thread = summarize_thread(&records, "019b1e7a0000", "fam-1", &prices);
        let footer = render_thread_usage(&thread);
        assert!(footer.contains("── usage ──"), "{footer}");
        assert!(footer.contains("claude-opus-4-6"), "{footer}");
    }
}
