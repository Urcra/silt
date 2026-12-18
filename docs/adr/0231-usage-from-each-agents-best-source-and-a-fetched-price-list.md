# 0231: Usage is read from each agent's best source, and priced from a fetched price list before the bundled one

- Status: accepted
- Date: 2026-12-18
- Amends: [ADR 0223](0223-token-usage-and-api-equivalent-cost-analytics.md) (prices are no longer only bundled: a list fetched at most daily comes before the bundled table; and ACP sessions' usage may come from the agent's own log or its adapter's `_meta.quota` rather than the turn's `usage`)
- Builds on: [ADR 0014](0014-live-collaboration-and-silt-driven-agents.md), [ADR 0134](0134-no-telemetry-and-an-offline-switch.md), [ADR 0169](0169-the-agents-side-never-waits-on-the-files-side.md)

## Context
ADR 0223 priced usage from a snapshot bundled into each build, and took an ACP session's usage from the `usage` its adapter gives at a turn's end. On a real machine both fell short (#1023):

- **The snapshot ages with the build.** It stopped at Claude 4.6 and GPT-5.4, so every model the agents offered since showed unpriced, and stays so until a release carries a newer table. The agents add models faster than Silt releases.
- **Agents' ACP adapters say less than their own logs, and not always what ACP asks.** ACP's `usage` is the turn's own, but:
  - Copilot's adapter (1.0.127) gives the session's running total, with cache reads and writes folded into `inputTokens`. Summed per turn it overcounted one store 14×, and priced the cache as uncached input. Its `events.jsonl` has every call's tokens, cache split and model (`session.usage_record`).
  - Antigravity's adapter reports no cache. Its `transcript_full.jsonl` gives each step's cache reads and model.
  - Claude's and Codex's adapters split the turn by model in the response's `_meta.quota.model_usage`, including subagents' calls, which the flat `usage` (Claude: the main loop only) leaves out. Codex counts cache reads inside `inputTokens`, Claude's adapter apart from it.
  - A model picker's choice may be an alias (Claude's `opus`, `default`) that names no price, and whose meaning moves with the agent.

## Decision
1. **Prices come from three places, first to last:** the person's overrides and aliases; a price list fetched from LiteLLM's public `model_prices_and_context_window.json`; the bundled table. The daemon fetches the list at most once a day, when usage is asked for, in the background, and keeps the first-party chat models from it, normalized and per million tokens, in `$SILT_HOME/model-prices.json`. A list that doesn't parse, or lists fewer than 50 models, is dropped and the one kept stays. A price's source reads `fetched` where the list gave it.
2. **The fetch is one of the switches ADR 0134 lists,** **Model prices** in Settings › Network: off when the machine is offline, and `SILT_MODEL_PRICES_URL` points it elsewhere or, empty, turns it off (tests do). The request carries nothing about the person or their usage. The bundled table stays, kept current at releases, so usage is priced offline and on a machine that never fetched.
3. **Each price may say where its long-context rates start** (`long_context_from`, 200K when unset), as Haiku 5.5's start at 100K and GPT-6's at 272K; LiteLLM's `*_above_Nk_tokens` keys give it.
4. **An ACP session's usage is read from the best source the agent has:**
   - the agent's own log, for Copilot and Antigravity, through the reader the daemon already keeps of it for compactions and work left running, off the agent's side's loop (ADR 0169). Each call is recorded as its own usage record marked `call`, and the turn's `usage` is then dropped, for the whole run, as both logs are found before they're written;
   - else the adapter's `_meta.quota.model_usage`, one record per model, with Codex's cache reads taken out of its input (told apart by `totalTokens`);
   - else the turn's `usage`, priced as the model the picker's choice stands for: its id when it carries a version, else its name or description where that does (`Opus 5.5`).
5. **Recorded usage is read again where it was read wrong.** The ACP reader turns an agent's running totals into each turn's own (Copilot's, until a total goes down, as when it starts again), leaving `call` records as they are. The usage rows' format is bumped so every family's are rebuilt from its deltas.

## Consequences
- New models are priced the day LiteLLM lists them, without a release; the bundled table needs updating only for offline machines.
- Silt makes one more connection of its own, to `raw.githubusercontent.com`, listed in the network guide and behind its switch. The prices are LiteLLM's: where they're wrong, so is the estimate until it's fixed there or overridden here.
- A model's price can differ between machines by when each last fetched. The hosted server prices from the bundled table only, as it connects only to what `server.toml` sets up.
- Copilot's and Antigravity's usage over ACP now matches their CLIs': cache split and per-call models. Sessions recorded before keep the adapter's totals, turned into turns but with Copilot's cache still inside its input, as only those were recorded.
- A log the agent writes somewhere Silt doesn't look (an account's own home the daemon doesn't resolve) falls back to the adapter's `usage`, as before.
