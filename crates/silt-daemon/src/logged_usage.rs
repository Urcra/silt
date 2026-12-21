//! What agents' turns over ACP took, read from each agent's own log for the
//! turns Silt recorded with less (ADR 0235). Before Silt counted turns by
//! model or from the agent's log, a turn was one record of what the ACP
//! adapter said: without its cache or model, and then without its
//! subagents. Each such turn is replaced, in this machine's usage rows only,
//! by the calls its agent's log has between it and the turn before.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use silt_acp::registry;
use silt_agents::{Call, Entry, antigravity, claude, codex, copilot};
use silt_store::{Store, UsageRow};
use silt_types::{FamilyId, ThreadId};

use crate::core::CoreError;

/// The agents whose logs say what each call took: each one's id in the ACP
/// registry, and as Silt captures its CLI, whose reader reads the log.
const LOGGED: [(&str, &str); 4] = [
    (registry::CLAUDE_AGENT, claude::AGENT),
    (registry::CODEX_AGENT, codex::AGENT),
    (registry::COPILOT_AGENT, copilot::AGENT),
    (registry::ANTIGRAVITY_AGENT, antigravity::AGENT),
];

/// How long after a turn ended its last call's line may still be written.
const SLACK_MS: i64 = 2_000;

#[derive(Debug, Clone, PartialEq)]
struct Turn {
    time_ms: i64,
    /// The row it was recorded with, where that is one to replace.
    recorded: Option<UsageRow>,
}

#[derive(Debug)]
struct Session {
    family: FamilyId,
    id: String,
    started_ms: Option<i64>,
    turns: Vec<Turn>,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct Spent {
    input: u64,
    output: u64,
    cache_read: u64,
    cache_write: u64,
    cache_write_1h: u64,
    reasoning: u64,
}

impl Spent {
    fn total(&self) -> u64 {
        self.input + self.output + self.cache_read + self.cache_write + self.cache_write_1h
    }
}

/// Imports in the background once the usage rows have caught up.
pub(crate) fn start(rows: crate::usage_rows::UsageRows, store: Store) {
    tokio::spawn(async move {
        if let Err(error) = rows.catch_up_all().await {
            tracing::warn!(%error, "usage rows didn't catch up; agents' logs weren't imported");
            return;
        }
        for (acp, cli) in LOGGED {
            match import(&store, acp, cli).await {
                Ok(0) => {}
                Ok(rows) => tracing::info!(agent = acp, rows, "imported usage from the agent's own log"),
                Err(error) => tracing::warn!(agent = acp, %error, "could not import usage from the agent's own log"),
            }
        }
    });
}

/// Imports what agent `acp`'s own logs say about its turns recorded with
/// less, once each; turns whose log isn't on this machine stay as they are.
async fn import(store: &Store, acp: &'static str, cli: &'static str) -> Result<usize, CoreError> {
    let rows = store.usage_rows_of_agent(acp).await?;
    let imported: HashSet<(ThreadId, String)> = store.usage_imported_keys(acp).await?.into_iter().collect();
    let started: HashMap<String, i64> = store.sessions_started(silt_agents::acp::AGENT).await?.into_iter().collect();
    let mut natives: HashMap<FamilyId, HashMap<String, Vec<String>>> = HashMap::new();
    let mut count = 0;
    for session in sessions_to_import(rows, &imported, &started) {
        let ids = match natives.entry(session.family) {
            std::collections::hash_map::Entry::Occupied(known) => known.into_mut(),
            std::collections::hash_map::Entry::Vacant(unknown) => {
                unknown.insert(crate::usage_rows::natives_in(store, session.family).await?)
            }
        }
        .get(&session.id)
        .cloned()
        .unwrap_or_default();
        if ids.is_empty() {
            continue;
        }
        let rows = tokio::task::spawn_blocking(move || read_logs(acp, cli, &ids).map(|calls| corrected(&session, &calls)))
            .await
            .map_err(|error| CoreError::Invalid(format!("reading an agent's log stopped: {error}")))?;
        if let Some(rows) = rows.filter(|rows| !rows.is_empty()) {
            store.put_usage_imported(&rows).await?;
            count += rows.len();
        }
    }
    Ok(count)
}

/// The sessions with turns to replace: those recorded as one row of a
/// turn under an id of Silt's (`<session>::<32 hex>`), not imported yet.
/// Turns counted by model (`<id>-<n>`) only bound the others, and calls
/// recorded from the agent's log aren't turns.
fn sessions_to_import(
    rows: Vec<UsageRow>,
    imported: &HashSet<(ThreadId, String)>,
    started: &HashMap<String, i64>,
) -> Vec<Session> {
    let mut turns: HashMap<(ThreadId, FamilyId, String), HashMap<String, Turn>> = HashMap::new();
    for row in rows {
        let Some((session, message)) = row.message_key.split_once("::") else { continue };
        let (turn, whole) = match message.split_once('-') {
            None if is_turn_id(message) => (message.to_owned(), true),
            Some((turn, n)) if is_turn_id(turn) && n.bytes().all(|byte| byte.is_ascii_digit()) => (turn.to_owned(), false),
            _ => continue,
        };
        let key = (row.thread, row.family, session.to_owned());
        let recorded = (whole && !imported.contains(&(row.thread, row.message_key.clone()))).then(|| row.clone());
        let entry = turns.entry(key).or_default().entry(turn).or_insert(Turn { time_ms: row.time_ms, recorded: None });
        entry.time_ms = entry.time_ms.max(row.time_ms);
        entry.recorded = entry.recorded.take().or(recorded);
    }
    turns
        .into_iter()
        .filter(|(_, turns)| turns.values().any(|turn| turn.recorded.is_some()))
        .map(|((_, family, id), turns)| {
            let mut turns: Vec<Turn> = turns.into_values().collect();
            turns.sort_by_key(|turn| turn.time_ms);
            Session { family, started_ms: started.get(&id).copied(), id, turns }
        })
        .collect()
}

fn is_turn_id(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|byte| byte.is_ascii_hexdigit())
}

/// The rows to keep in place of each turn to replace: per model, its own
/// calls in its row's key, and each subagent's under that subagent's side.
/// A turn the log has no calls of its own for keeps what it was recorded
/// with.
fn corrected(session: &Session, calls: &[Call]) -> Vec<UsageRow> {
    let sides: Vec<&str> = {
        let mut sides: Vec<&str> = calls.iter().filter_map(|call| call.side.as_deref()).collect();
        sides.sort_unstable();
        sides.dedup();
        sides
    };
    let mut rows = Vec::new();
    let mut from = session.started_ms.map_or(i64::MIN, |started| started - SLACK_MS);
    for turn in &session.turns {
        let until = turn.time_ms + SLACK_MS;
        if let Some(recorded) = &turn.recorded {
            let spent = |side: Option<&str>| {
                spent_by_model(
                    calls.iter().filter(|call| call.side.as_deref() == side && call.time_ms > from && call.time_ms <= until),
                )
            };
            let own = spent(None);
            if own.is_empty() {
                rows.push(recorded.clone());
            }
            rows.extend(rows_of(recorded, &recorded.message_key, "", own));
            let turn_id = recorded.message_key.rsplit("::").next().unwrap_or_default();
            for side in &sides {
                rows.extend(rows_of(recorded, &format!("{}:{side}:{turn_id}", session.id), side, spent(Some(side))));
            }
        }
        from = until;
    }
    rows
}

/// What `calls` spent on each model, the most first.
fn spent_by_model<'a>(calls: impl Iterator<Item = &'a Call>) -> Vec<(Option<String>, Spent)> {
    let mut by_model: Vec<(Option<String>, Spent)> = Vec::new();
    for call in calls {
        let Entry::Usage { model, input, output, cache_read, cache_write, cache_write_1h, reasoning, .. } = &call.usage else {
            continue;
        };
        let at = match by_model.iter().position(|(seen, _)| seen == model) {
            Some(at) => at,
            None => {
                by_model.push((model.clone(), Spent::default()));
                by_model.len() - 1
            }
        };
        let spent = &mut by_model[at].1;
        spent.input += input;
        spent.output += output;
        spent.cache_read += cache_read;
        spent.cache_write += cache_write;
        spent.cache_write_1h += cache_write_1h;
        spent.reasoning += reasoning;
    }
    by_model.sort_by_key(|(_, spent)| std::cmp::Reverse(spent.total()));
    by_model
}

/// One row per model, the first under `key` and the others beside it.
fn rows_of(recorded: &UsageRow, key: &str, side: &str, spent: Vec<(Option<String>, Spent)>) -> Vec<UsageRow> {
    spent
        .into_iter()
        .enumerate()
        .map(|(n, (model, spent))| UsageRow {
            thread: recorded.thread,
            message_key: if n == 0 { key.to_owned() } else { format!("{key}:{}", model.as_deref().unwrap_or("unknown")) },
            family: recorded.family,
            side: side.to_owned(),
            time_ms: recorded.time_ms,
            agent: recorded.agent.clone(),
            model,
            input_tokens: spent.input,
            cache_read_tokens: spent.cache_read,
            cache_write_tokens: spent.cache_write,
            cache_write_1h_tokens: spent.cache_write_1h,
            output_tokens: spent.output,
            reasoning_tokens: spent.reasoning,
            cost_micros: None,
            is_local: false,
        })
        .collect()
}

/// Where agent `acp`'s log of its session `native` is on this machine.
fn log_of(acp: &str, native: &str) -> Option<PathBuf> {
    match acp {
        registry::CLAUDE_AGENT => claude::transcript_anywhere(Path::new(""), native),
        registry::CODEX_AGENT => codex::rollout_anywhere(native, None),
        registry::COPILOT_AGENT => copilot::events_anywhere(native),
        registry::ANTIGRAVITY_AGENT => antigravity::transcript_of(native).filter(|path| path.exists()),
        _ => None,
    }
}

/// The calls in the logs of agent `acp`'s sessions `ids`, or none when no
/// log of theirs is on this machine. Claude Code keeps each subagent's in
/// a log of its own, whose calls are that subagent's.
fn read_logs(acp: &str, cli: &str, ids: &[String]) -> Option<Vec<Call>> {
    let mut calls = Vec::new();
    let mut found = false;
    for id in ids {
        let Some(path) = log_of(acp, id) else { continue };
        let Ok(lines) = std::fs::read_to_string(&path) else { continue };
        found = true;
        calls.extend(silt_agents::calls_in(cli, &lines));
        if acp == registry::CLAUDE_AGENT {
            calls.extend(claude_subagents_calls(&path, &lines));
        }
    }
    let theirs: HashSet<String> =
        calls.iter().filter(|call| call.side.is_some()).filter_map(|call| message_of(call).map(str::to_owned)).collect();
    calls.retain(|call| call.side.is_some() || message_of(call).is_none_or(|message| !theirs.contains(message)));
    found.then_some(calls)
}

/// The calls of the subagents of the Claude Code session whose transcript
/// at `path` holds `lines`, each under the side Silt records it as: the
/// tool call that started it.
fn claude_subagents_calls(path: &Path, lines: &str) -> Vec<Call> {
    let started = claude::subagents_started(lines);
    let mut calls = Vec::new();
    for (agent, log) in claude::subagent_transcripts(path) {
        let Ok(lines) = std::fs::read_to_string(&log) else { continue };
        let side = started.get(&agent).cloned().unwrap_or_else(|| format!("agent-{agent}"));
        calls.extend(
            silt_agents::calls_in(claude::AGENT, &lines).into_iter().map(|call| Call { side: Some(side.clone()), ..call }),
        );
    }
    calls
}

fn message_of(call: &Call) -> Option<&str> {
    match &call.usage {
        Entry::Usage { message, .. } => Some(message),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SESSION: &str = "0123456789abcdef0123456789abcdef";

    fn turn_id(n: u8) -> String {
        format!("{n:0>32}")
    }

    fn recorded(key: &str, time_ms: i64) -> UsageRow {
        UsageRow {
            thread: ThreadId(1),
            message_key: key.into(),
            family: FamilyId(2),
            side: String::new(),
            time_ms,
            agent: registry::CLAUDE_AGENT.into(),
            model: Some("opus".into()),
            input_tokens: 50,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
            cache_write_1h_tokens: 0,
            output_tokens: 400,
            reasoning_tokens: 0,
            cost_micros: None,
            is_local: false,
        }
    }

    fn call(time_ms: i64, side: Option<&str>, model: &str, cache_read: u64) -> Call {
        Call {
            time_ms,
            side: side.map(str::to_owned),
            usage: Entry::Usage {
                message: format!("msg-{time_ms}"),
                input: 10,
                output: 100,
                cache_read,
                cache_write: 5,
                cache_write_1h: 0,
                reasoning: 0,
                model: Some(model.into()),
                cost_micros: None,
                local: false,
            },
        }
    }

    #[test]
    fn whole_turns_not_imported_are_replaced_and_turns_by_model_only_bound_them() {
        let key = |id: &str| format!("{SESSION}::{id}");
        let rows = vec![
            recorded(&key(&turn_id(1)), 1_000),
            recorded(&key(&format!("{}-0", turn_id(2))), 2_000),
            recorded(&key(&format!("{}-1", turn_id(2))), 2_100),
            recorded(&key(&turn_id(3)), 3_000),
            recorded(&key("msg_from_the_log"), 3_500),
        ];
        let imported = [(ThreadId(1), key(&turn_id(3)))].into();
        let sessions = sessions_to_import(rows, &imported, &[(SESSION.to_owned(), 500)].into());
        assert_eq!(sessions.len(), 1);
        let session = &sessions[0];
        assert_eq!(session.started_ms, Some(500));
        let turns: Vec<(i64, bool)> = session.turns.iter().map(|turn| (turn.time_ms, turn.recorded.is_some())).collect();
        assert_eq!(turns, [(1_000, true), (2_100, false), (3_000, false)]);

        let done = [(ThreadId(1), key(&turn_id(1)))].into();
        assert!(sessions_to_import(vec![recorded(&key(&turn_id(1)), 1_000)], &done, &HashMap::new()).is_empty());
    }

    #[test]
    fn each_turn_takes_the_calls_since_the_turn_before_by_model_with_its_subagents_beside_it() {
        let key = |n: u8| format!("{SESSION}::{}", turn_id(n));
        let session = Session {
            family: FamilyId(2),
            id: SESSION.into(),
            started_ms: Some(10_000),
            turns: vec![
                Turn { time_ms: 20_000, recorded: Some(recorded(&key(1), 20_000)) },
                Turn { time_ms: 30_000, recorded: None },
                Turn { time_ms: 40_000, recorded: Some(recorded(&key(3), 40_000)) },
                Turn { time_ms: 50_000, recorded: Some(recorded(&key(4), 50_000)) },
            ],
        };
        let calls = [
            call(5_000, None, "claude-opus-5-5", 1),
            call(12_000, None, "claude-opus-5-5", 1_000),
            call(15_000, None, "claude-opus-5-5", 2_000),
            call(16_000, Some("toolu_1"), "claude-haiku-5-5", 300),
            call(23_000, None, "claude-opus-5-5", 9),
            call(25_000, None, "claude-opus-5-5", 9_000),
            call(35_000, None, "claude-opus-5-5", 4_000),
            call(36_000, None, "claude-sonnet-5-5", 10),
        ];
        let rows = corrected(&session, &calls);
        let read: Vec<(&str, &str, Option<&str>, u64, u64)> = rows
            .iter()
            .map(|row| {
                (row.message_key.as_str(), row.side.as_str(), row.model.as_deref(), row.cache_read_tokens, row.output_tokens)
            })
            .collect();
        let subagent = format!("{SESSION}:toolu_1:{}", turn_id(1));
        let sonnet = format!("{}:claude-sonnet-5-5", key(3));
        assert_eq!(
            read,
            [
                (key(1).as_str(), "", Some("claude-opus-5-5"), 3_000, 200),
                (subagent.as_str(), "toolu_1", Some("claude-haiku-5-5"), 300, 100),
                (key(3).as_str(), "", Some("claude-opus-5-5"), 4_000, 100),
                (sonnet.as_str(), "", Some("claude-sonnet-5-5"), 10, 100),
                (key(4).as_str(), "", Some("opus"), 0, 400),
            ],
            "a call before the session started is another's; the turn by model's calls are its own; a turn without calls keeps its row",
        );
        assert!(rows.iter().all(|row| row.thread == ThreadId(1) && row.family == FamilyId(2) && row.cost_micros.is_none()));
        assert_eq!(rows[1].time_ms, 20_000, "a subagent's row is dated as its turn");
    }
}
