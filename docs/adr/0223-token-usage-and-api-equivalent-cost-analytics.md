# 0223: Token usage and API-equivalent cost analytics are derived from recorded sessions

- Status: proposed
- Date: 2026-12-15
- Builds on: [ADR 0007](0007-capture-underneath-agent-clis.md), [ADR 0018](0018-daemon-optional-capture.md), [ADR 0034](0034-performance-budgets.md), [ADR 0044](0044-web-ui-architecture.md), [ADR 0095](0095-agent-plan-usage-in-the-composer.md), [ADR 0169](0169-the-agents-side-never-waits-on-the-files-side.md), [ADR 0183](0183-the-server-holds-the-rooms-in-use.md), [ADR 0214](0214-a-threads-history-is-paged-from-rows-kept-per-entry.md)

## Context
Silt records every agent's verbatim session lines in `ConvOp::Native`, and already polls live subscription quotas (Claude's 5-hour and weekly limits, Codex, Antigravity, Copilot) under ADR 0095. However, Silt does not record full token breakdowns or model names per turn, thread, or family (#107), nor does it show where usage went across agents, projects, models, and days, or what that usage would have cost at API list prices.

Earlier `Entry::Usage` only kept `(message, input, output)`—collapsing uncached input, cache reads, and cache writes into one number, dropping model names and reasoning tokens—and Codex, Gemini, OpenCode, Copilot, and `local` did not emit `Entry::Usage` at all. Reading raw delta logs across every family on each `/api/usage` request would also exceed ADR 0034's 100 ms read budget and risk blocking a daemon side (ADR 0169).

## Decision
1. **Expand `Entry::Usage` and `UsageView` without bumping `silt_proto::PROTOCOL`.**
   `Entry::Usage` and `UsageView` carry `input` (uncached read), `cache_read`, `cache_write`, `cache_write_1h`, `output` (total written, including reasoning), `reasoning`, `model`, `cost_usd`, and `local`, all with backward-compatible serde defaults. Native agent logs already carry these fields verbatim in `ConvOp::Native`; ACP's `"t": "usage"` JSON records gain optional fields for cache, reasoning, model, and local runs; `silt-local` reports accumulated turn token usage in `PromptResponse::usage`.

2. **Keep pricing and aggregation in a pure crate (`silt-usage`).**
   `silt-usage` has no I/O and compiles for `wasm32-unknown-unknown`. It embeds an offline bundled snapshot of model API rates (USD per 1M input, cache read, 5m/1h cache write, output, and `>200k` context tiers), supports user rate overrides and model alias mapping persisted in `$SILT_HOME/usage_prices.json`, marks `local` models as `$0.00 (local)` rather than unpriced, computes cache savings, and aggregates usage across agents, projects, workspaces, models, threads, families, and hour/day buckets.

3. **Maintain derived incremental usage rows in both `silt-store` and `silt-server`.**
   Following ADR 0214 (`history_rows`) and ADR 0183 (`silt-server` index):
   - `silt-store` keeps `usage_families (family_id, format, through)` and `usage_rows`, upserting by `(thread_id, message_key)` so streaming re-emits (Claude Code, Gemini) deduplicate naturally. A background writer in `silt-daemon` catches up off both daemon sides in 1,000-delta batches, and queries catch up any trailing families before reading. Capture without a daemon still writes only deltas (ADR 0018).
   - `silt-server` keeps the same `usage_rows` table updated inside its family indexer, answering `/app/api/usage` and `/app/api/threads/{id}/usage` filtered by the signed-in `Viewer`'s visibility.

4. **Surface usage in Settings › Usage, Thread Details, Merge Requests, and CLI.**
   - Usage lives as a tab under **Settings → You** (`/settings/usage`, with `/usage` redirecting per ADR 0044) rather than adding another top-level sidebar item, with **Cost**, **Tokens**, and **Limits** (reusing ADR 0095's `UsagePanel`) tabs, period/project/agent/subagent filters, stacked daily/hourly activity chart, breakdowns (`Models`, `Projects`, `Agents`, `Threads`, `Day`/`Hour`), and dialogs for model details and custom prices/aliases.
   - Thread Details and turn footers, Merge Request review, `silt show`, and `silt usage` all share the same usage views through `silt_proto::view`.

## Consequences
- Usage works 100% offline out of the box with zero external pricing requests, while still letting users price new or private models via overrides or aliases.
- Retroactive usage is immediately indexed from existing recorded and imported Silt threads across all supported CLI and ACP agents, and syncs across machines with the log.
- Querying `/api/usage`, `/app/api/usage`, and `/api/threads/{id}/usage` reads indexed SQLite rows in milliseconds without loading family rooms or touching either daemon side.
- Both daemon and server maintain their own SQLite `usage_rows` tables with matching schemas, sharing pricing and aggregation logic in `silt-usage`.
