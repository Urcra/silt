//! What a turn took on each model, where the agent says in its response's
//! `_meta.quota.model_usage`, as Claude's and Codex's adapters do.

use serde_json::{Map, Value};

/// Tokens a turn spent on one model; `input` leaves out cache reads and writes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelUsage {
    pub model: String,
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub cache_write: u64,
    pub reasoning: u64,
}

/// The counts in an ACP `usage`, which both protocol versions give alike.
pub(crate) struct Counts {
    pub(crate) input: u64,
    pub(crate) output: u64,
    pub(crate) cache_read: Option<u64>,
    pub(crate) cache_write: Option<u64>,
    pub(crate) reasoning: Option<u64>,
}

/// [`crate::Event::TurnUsage`] for a turn whose response carried `counts`
/// and `meta`, if either says what it took.
pub(crate) fn event(counts: Option<Counts>, meta: Option<&Map<String, Value>>) -> Option<crate::Event> {
    let by_model = by_model(meta);
    let counts = counts.or_else(|| {
        (!by_model.is_empty()).then(|| Counts {
            input: by_model.iter().map(|row| row.input).sum(),
            output: by_model.iter().map(|row| row.output).sum(),
            cache_read: Some(by_model.iter().map(|row| row.cache_read).sum()),
            cache_write: Some(by_model.iter().map(|row| row.cache_write).sum()),
            reasoning: Some(by_model.iter().map(|row| row.reasoning).sum()),
        })
    })?;
    let reasoning = counts.reasoning.unwrap_or(0);
    Some(crate::Event::TurnUsage {
        input: counts.input,
        output: counts.output.max(reasoning),
        cache_read: counts.cache_read.unwrap_or(0),
        cache_write: counts.cache_write.unwrap_or(0),
        reasoning,
        by_model,
    })
}

pub(crate) fn by_model(meta: Option<&Map<String, Value>>) -> Vec<ModelUsage> {
    let rows = meta.and_then(|meta| meta.get("quota")).and_then(|quota| quota.get("model_usage")).and_then(Value::as_array);
    rows.into_iter().flatten().filter_map(model_usage).collect()
}

fn model_usage(row: &Value) -> Option<ModelUsage> {
    let model = row.get("model")?.as_str().filter(|model| !model.is_empty())?;
    let counts = row.get("token_count")?;
    let count = |key: &str| counts.get(key).and_then(Value::as_u64).unwrap_or(0);
    let (input, output, cache_read, cache_write) =
        (count("inputTokens"), count("outputTokens"), count("cachedInputTokens"), count("cachedWriteTokens"));
    let reasoning = count("reasoningOutputTokens");
    // Codex counts cache reads inside `inputTokens`, so its total leaves them
    // out; Claude's adapter counts them apart, and in its total.
    let reads_inside_input = counts.get("totalTokens").and_then(Value::as_u64) == Some(input + output) && cache_read > 0;
    let input = if reads_inside_input { input.saturating_sub(cache_read) } else { input };
    let spent = ModelUsage { model: model.to_owned(), input, output: output.max(reasoning), cache_read, cache_write, reasoning };
    (spent.input + spent.output + spent.cache_read + spent.cache_write > 0).then_some(spent)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn read(meta: Value) -> Vec<ModelUsage> {
        by_model(meta.as_object())
    }

    #[test]
    fn claude_s_rows_keep_their_cache_apart_and_name_each_model() {
        let rows = read(json!({"quota": {
            "token_count": {"totalTokens": 1, "inputTokens": 1, "outputTokens": 0},
            "model_usage": [
                {"model": "claude-opus-5-5", "token_count": {"totalTokens": 2_432_729 + 32 + 10_447 + 4_957, "inputTokens": 32, "cachedInputTokens": 2_432_729, "cachedWriteTokens": 10_447, "outputTokens": 4_957, "reasoningOutputTokens": 0}},
                {"model": "claude-haiku-5-5", "token_count": {"totalTokens": 900, "inputTokens": 800, "cachedInputTokens": 0, "cachedWriteTokens": 0, "outputTokens": 100}},
                {"model": "claude-sonnet-5-5", "token_count": {"totalTokens": 0, "inputTokens": 0, "outputTokens": 0}}
            ]
        }}));
        assert_eq!(rows.len(), 2, "a model that spent nothing is left out");
        assert_eq!(
            rows[0],
            ModelUsage {
                model: "claude-opus-5-5".into(),
                input: 32,
                output: 4_957,
                cache_read: 2_432_729,
                cache_write: 10_447,
                reasoning: 0
            }
        );
        assert_eq!(rows[1].model, "claude-haiku-5-5");
    }

    #[test]
    fn codex_s_cache_reads_come_out_of_its_input() {
        let rows = read(json!({"quota": {"model_usage": [
            {"model": "gpt-6.2-sol", "token_count": {"totalTokens": 120_500, "inputTokens": 120_000, "cachedInputTokens": 100_000, "outputTokens": 500, "reasoningOutputTokens": 200}}
        ]}}));
        assert_eq!(
            rows,
            [ModelUsage {
                model: "gpt-6.2-sol".into(),
                input: 20_000,
                output: 500,
                cache_read: 100_000,
                cache_write: 0,
                reasoning: 200
            }]
        );
    }

    #[test]
    fn an_agent_that_says_nothing_has_no_rows() {
        assert!(by_model(None).is_empty());
        assert!(read(json!({"claudeCode": {}})).is_empty());
        assert!(read(json!({"quota": {"model_usage": [{"token_count": {"inputTokens": 5}}]}})).is_empty());
    }
}
