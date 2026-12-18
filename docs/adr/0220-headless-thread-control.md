# 0220: Headless thread control from scripts and agents

- Status: accepted
- Date: 2026-12-15
- Builds on: [ADR 0022](0022-agent-runtime.md), [ADR 0024](0024-per-person-state.md), [ADR 0111](0111-steering-without-stopping.md), [ADR 0138](0138-enter-steers-mid-turn.md), [ADR 0150](0150-a-new-threads-agent-starts-after-a-listing.md), [ADR 0169](0169-the-agents-side-never-waits-on-the-files-side.md), [ADR 0171](0171-a-terminal-ui.md)

## Context

Unattended workflows—such as systemd timers, alert hooks, or a watcher agent starting a triage thread—need to start threads, post follow-up digests or events into open threads, wait for state transitions, and settle completed threads without a browser or interactive terminal.

The daemon already implements the underlying operations over its socket (`Request::AcpStart`, `Request::AcpPrompt`, `Request::AcpSteer`, `Request::Live`, `Request::ThreadState`, `Request::Events`), and persists each thread's agent choice and settings in `silt_store::AgentRunRecord`. However, those operations are only exposed through the daemon's internal web API (`/api/agents/start`, `/api/threads/{id}/agent/prompt`, `/api/threads/{id}/live`, `PATCH /api/threads/{id}/state`) behind `silt open --no-browser`'s bearer token, which is not a stable interface.

Scripts also hit three behavioral gaps in the current runtime:
1. `Request::AcpStart` returns as soon as the thread exists and the ACP child spawns (`AgentState::Starting`); startup failures (expired sign-in, plan limit reached, process crash before `initialize`) only surface asynchronously on `AgentStatus` as free-form text rather than machine-readable error kinds.
2. Prompting a thread whose agent has stopped (`AgentState::Stopped` or absent from `Core::acp`) queues the prompt without restarting the agent.
3. Checking whether a thread became active or went idle requires polling, and an agent cannot settle its own thread when finished.

## Decision

**Expose a stable CLI surface under `silt thread` over the daemon's socket, plus a `silt_settle` MCP tool.**

1. **`silt thread new`** — starts a new thread and its ACP agent in a clone (or `--chat`):
   - Flags: `--clone <path>` (defaults to cwd unless `--chat`), `--agent <id>`, repeatable `--setting <key>=<value>`, `--mode <mode>`, `--preset <ask|auto|plan|full>`, `--isolated` / `--here` (isolated managed checkout by default), `--base <ref>`, `--visibility <private|org|team:name>`, `--workspace <id>`, `--title <text>` (recorded immediately via `ConvOp::Title`), repeatable `--label <key>=<value>` (added with [ADR 0221](0221-thread-labels.md)), `--prompt <text>` / `--prompt-file <path|->`, `--print-id`, `--json`.
   - **Startup verification:** by default, `silt thread new` waits on `Request::Events` until the agent leaves `Starting` (reaches `Idle`, `Working`, `AwaitingPermission`, `AwaitingInput`, or fails) up to `--start-timeout` (default `60s`; `--no-wait` returns immediately after spawn).
   - **Structured start errors and exit codes:** `AgentStatus` carries `start_error: Option<StartErrorKind>` alongside `error: Option<String>`, classifying `unknown_agent`, `not_installed`, `sign_in_required`, `plan_limit`, `workspace_refused`, `sandbox_failed`, `start_timeout`, and `process_failed`. `silt thread new` prints the error (or JSON with `--json`) and exits non-zero with distinct exit codes so scripts can tell transient/account failures from bad arguments and fall back to another agent.

2. **`silt thread prompt <thread>`** — posts into an open (unsettled) thread:
   - Flags: `--text <text>` or `--file <path|->`, `--steer` (opt-in mid-turn steer via `AcpSteer`), `--plan`, `--unsettle`, `--json`.
   - **Settled threads are refused by default:** a thread must be unsettled to prompt to it. If the thread is settled and `--unsettle` is not passed, `silt thread prompt` fails with `thread_settled` and a non-zero exit code—preventing a race where an agent settles a completed triage thread right before a script posts a new occurrence. Passing `--unsettle` reopens and prompts it explicitly.
   - **Delivery:** when idle or awaiting input, sends immediately (`"sent"`); when working, queues (`"queued"`) by default or steers (`"steering"` / `"queued"`) with `--steer`; when no agent is running (`Stopped` or absent from `Core::acp`), restarts the thread's agent automatically using its persisted `AgentRunRecord` (`agent`, `settings`, `mode`, `preset`, `sandbox`, `computer`) with the prompt attached (`"started"`).

3. **`silt thread status <thread>`** — reads live agent and personal thread state:
   - Reports a stable schema (human-readable text by default, JSON with `--json`): `thread`, `running`, `agent`, `agent_id`, `state`, `waiting_on_owner`, `start_error`, `error`, `queued`, and `settled`.
   - **`--wait-until <state>` and `--timeout <duration>`:** subscribes to `Request::Events` (ADR 0171) after reading the initial snapshot, returning immediately if the condition already holds or exiting with code `124` on timeout. Accepted wait targets: `active` (`working` or `idle`), `idle`, `working`, `waiting` (`waiting_on_owner`), `stopped`, `settled`, and `terminal` (`idle`, `waiting`, `error`, `stopped`, or `settled`).

4. **`silt thread settle <thread>` and `silt_settle` MCP tool**:
   - `silt thread settle <thread>` (with `--unsettle` to reverse) sends `Request::ThreadState` with `settled = true` (ADR 0024). `Personal::change_thread_state` persists locally and immediately triggers a sync round to the server so every device sees the thread as settled.
   - **`silt_settle` MCP tool:** added to `silt-mcp` (`WRITING_TOOLS`) and dispatched through `Request::Scoped { token, .. }` so an agent can only settle its own thread. Settling does not cancel the current turn; the agent finishes cleanly and the thread stays settled.

## Consequences

- Shell scripts, systemd services, and watcher agents no longer depend on `silt open --no-browser` or internal `/api/*` endpoints.
- Refusing `silt thread prompt` on a settled thread closes the check-then-prompt race cleanly: if a triage agent settles its thread just before a new alert arrives, the script gets `thread_settled` and starts a new thread instead of reopening the closed one.
- Fallback agent selection remains in caller scripts using `silt thread new` exit codes and `silt thread status --wait-until`, keeping retry policy out of the daemon.
- No wire protocol bump (`PROTOCOL` stays `32`) and no SQLite schema migration are required.
