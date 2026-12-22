# 0236: Codex and Claude Code driven directly, not through ACP adapters

- Status: accepted
- Date: 2026-12-22
- Amends: [ADR 0017](0017-acp-agents-only.md) (agents started from the web UI are ACP agents), [ADR 0142](0142-agents-run-at-the-versions-silt-checked.md) (what Silt pins for Codex and Claude Code)
- Builds on: [ADR 0050](0050-acp-v2-and-turns-the-agent-opens.md) (turns and wakes), [ADR 0051](0051-subagents-and-background-tasks.md) (subagents), [ADR 0093](0093-silt-sandboxes-the-agents-it-starts.md) (the sandbox)

## Context
Silt starts Codex and Claude Code through ACP adapters, `codex-acp` and `claude-agent-acp`. Each adapter wraps the vendor's own protocol and bundles its own copy of the CLI. That has costs:
- **Two versions to keep in step.** ADR 0142 pins the adapter, but the adapter decides which CLI runs. A fix in Codex or Claude Code reaches Silt only once the adapter takes it and Silt bumps the adapter. The person's own `codex` or `claude` is another version again, on the same config and session files.
- **Features the adapters drop or bend.** In one Codex thread (#1136, #1137):
  - `codex-acp` 2.6.0 never tied a subagent to the call that started it, so Silt dropped the subagent's work;
  - 2.16.1 named that call with an id Silt can't file;
  - a call came announced with a placeholder and updated, so history held it two or three times;
  - edits came as "Editing files" with no input;
  - the context window couldn't be chosen: Codex sets it per thread through `thread/start`'s `config`, which the adapter builds itself.
- **What the vendors' protocols offer that the adapters don't pass on:**
  - forking a conversation (`thread/fork`, `--fork-session`);
  - rewinding to a turn (`thread/revert`, `--resume-session-at`);
  - compacting (`thread/compact/start`);
  - changing settings mid-thread (`thread/settings/update`, `set_model`);
  - carrying a hand-off as conversation items rather than one long prompt (`thread/inject_items`).

  These are what Silt is about (ADR 0006): forks, and history across compaction.
- **Silt already relies on vendor extensions through ACP**, such as Claude's `promptQueueing`, so for these two the generic path isn't generic.

Both protocols can be spoken from Rust:
- **Codex:** `codex app-server generate-json-schema` publishes app-server's JSON-RPC, and it marks experimental fields as such.
- **Claude Code:** the stream-json protocol and its control messages aren't documented as public. But Anthropic's MIT-licensed `claude-agent-sdk-python` implements all of it in readable code: `initialize`, `can_use_tool`, `interrupt`, `set_permission_mode`, `set_model`, `mcp_message`, `rewind_files` and the task events.

## Decision
**Silt drives Codex through `codex app-server` and Claude Code through its stream-json protocol, in Rust, with the CLI as the one thing pinned.** Every other agent stays on ACP.

- **Same events.** A driver is a way of speaking to the agent's process (`silt_acp::Driver`), behind `silt_acp::start`. It comes out as the same `Event`s and takes the same `Command`s as the ACP host. So the daemon, capture, the web UI and the TUI don't change, and neither does what they rely on:
  - turns and wakes (ADR 0050);
  - steering, cancel, permissions and modes (ADR 0048, ADR 0118);
  - subagents (ADR 0051);
  - usage;
  - the sandbox (ADR 0093), which wraps the CLI as it wraps an adapter;
  - the allow-listed environment.
- **Same agents.** The direct drivers run the agents Silt knows as `codex-acp` and `claude-acp`, under those ids. Threads, workspace rules, accounts, memory and sign-in, all keyed by them, carry over. Only how Silt speaks to the CLI changes.
- **Claude from Rust, no sidecar.** Silt speaks Claude Code's stream-json and control messages itself, following the Python SDK, credited in NOTICE. A Node sidecar on the TypeScript SDK would bring back a second pin.
- **Which CLI runs.** The installed CLI, found as `silt claude` finds it (`SILT_<CLI>_BIN`, else `PATH`), when its version is in the range Silt checked. Otherwise Silt downloads the checked version, checksum-verified as registry binaries are, or says what to install. The per-agent choice of installed or bundled CLI (#1054) stays for forcing one.
- **What's pinned.** A checked CLI range per agent replaces the adapter pin, kept where `registry-snapshot.json` keeps pins: the lowest version that works and the highest checked. The scheduled check (#314) bumps these ranges.
- **Settings the vendor's protocol has, offered as an agent's settings.** Codex's context window is a setting like Copilot's context tier. It offers each model's default up to its `max_context_window`, applied through `thread/start`'s `config` (`model_context_window`).
- **In steps:**
  1. The drivers land as the default for Codex and Claude Code wherever their CLI is installed, so they're used and tested from the start. Without the CLI, Silt starts the ACP adapter as before. `SILT_DIRECT_AGENTS=none` goes back to the adapters, and a list such as `codex` drives only those directly.
  2. Each driver is checked as ADR 0142 asks: `initialize`, steering mid-turn, cancel, a permission answered from Silt, subagents. Its ACP adapter stays as the fallback for one release after that, chosen per agent.
  3. Then the adapter goes, for that agent.

## Consequences
- **One version per agent on a machine**, when the installed CLI is in range. The terminal's `codex` and Silt's threads run the same one, and updating it (#1000) reaches the threads.
- **Silt owns two protocol clients**, which move with the CLIs. The checked range contains that: a CLI past it runs marked "Not checked by Silt yet.", and below it Silt refuses with the version to update to.
- **Claude Code's protocol isn't public.** A change to it can break the driver without notice. The range and the scheduled check catch it, and the ACP adapter stays as a fallback until the direct driver has run a release.
- **Tests** speak each protocol with recorded sessions: Codex's app-server and Claude Code's stream-json, as `silt-fake-agent` does for ACP.
- **No new UI for the driver itself;** the variable is the way back while the adapters stay. Settings the drivers add, such as Codex's context window, show where an agent's settings show.
