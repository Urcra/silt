# 0235: Usage recorded short is read again from the agent's own log, on the machine that has it

- Status: accepted
- Date: 2026-12-21
- Amends: [ADR 0231](0231-usage-from-each-agents-best-source-and-a-fetched-price-list.md) (sessions recorded before it are no longer left with the adapter's totals where the agent's own log is on the machine)
- Builds on: [ADR 0223](0223-token-usage-and-api-equivalent-cost-analytics.md), [ADR 0169](0169-the-agents-side-never-waits-on-the-files-side.md)

## Context
ADR 0231 fixed how an ACP turn's usage is recorded from then on, but kept what had been recorded. On two real machines, what had been recorded is a small part of what was spent (#1131):

- Claude Code over ACP was recorded, until then, as each turn's input and output only: no cache, which is ~97% of its tokens, and no model. One Windows machine has ~13M tokens recorded where Claude Code's own logs have ~7.2B for the same months; Fable 5.2 alone was ~1.5B.
- A build between the two recorded a turn's cache, but not its subagents': 336M tokens in three days on one machine.
- Copilot's and Antigravity's turns were recorded the same way, without their cache. Codex's were recorded without their model.

The agents' own logs still have every call, with its time, model and cache split, and Claude Code keeps each subagent's log beside the session's. The ACP `session` record names the agent's own id for the session (`native`), so the log can be found. Logs don't last for ever: Claude Code deletes old ones (`cleanupPeriodDays`, 30 days by default).

## Decision
1. **A turn recorded as one row from the adapter is read again from the agent's log,** for Claude Code, Codex, GitHub Copilot and Antigravity over ACP. Such a turn's row is keyed `<session>::<32 hex>`. The turns counted by model (`<id>-<n>`) and the calls recorded from a log are left alone, but still mark where one turn ends and the next begins.
2. **A turn is replaced by the calls in its agent's log since the turn before,** from when the session started here, allowing 2 s for a line written after the turn ended. Its own calls go in its row, one row per model; each subagent's calls go in a row of their own, under the side Silt records that subagent as. For Claude Code, that's the tool call that started it. A turn its log has no calls for keeps what it was recorded with. Each agent's log is read by the reader capturing its CLI already uses (`silt_agents::calls_in`), so the calls are counted as that agent's own sessions are.
3. **The rows are this machine's, not the history's.** They are kept in the store's `usage_imported` table, in place of the turns' own rows in `usage_rows`. When a family's usage rows are rebuilt from its deltas, the imported rows are put back first, and the deltas' rows for the same keys don't overwrite them. Nothing is written into a thread's history, because:
   - a line written into an old thread is activity, and would bring every such thread back to the top of the list;
   - the per-turn usage the thread view shows comes from the history's records, in order, so calls appended now would all count toward the last turn;
   - the log is on one machine. The others, and the hosted server, keep what was recorded, priced as ADR 0231 and #1130 price it.
4. **It runs once each time the daemon starts,** on the agents' side's daemon, in the background after the usage rows catch up, off both sides' loops. A turn already imported isn't read again. A session whose log isn't on this machine is skipped, and looked for again at the next start. The usage rows' format is bumped once so each family's rows record their ACP sessions' `native` ids.

## Consequences
- Usage over ACP recorded before ADR 0231 counts what was spent wherever the log is still on the machine, with each call's model, so it's priced too.
- Where the log is gone, or on another machine, the turn stays as it was recorded. Silt can't recover more than the agent kept.
- A thread's per-turn usage in the thread view still shows what was recorded: only Settings › Usage, `silt usage` and a thread's totals read the rows.
- A session the agent continued from before Silt started it counts only the calls since. A turn that ran for longer than the turns around it can't be told apart from them except by time, so a call written over 2 s after its turn ended counts toward the next.
- Gemini CLI, OpenCode, Qudiks and `local` aren't read again: their turns over ACP were recorded from their adapters, which `local`'s is exact for, and the others have no log reader per call yet.
