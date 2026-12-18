# 0233: Per-agent CLI source, checked CLI ranges and installed CLI updates

- Status: accepted
- Date: 2026-12-18
- Amends: [ADR 0142](0142-agents-run-at-the-versions-silt-checked.md) (adds a per-agent choice between the bundled pin and the installed CLI on `PATH`, checked CLI version ranges alongside the adapter pins, and confirmed updates of an installed CLI up to the highest checked version)
- Builds on: [ADR 0005](0005-acp-registry.md), [ADR 0016](0016-security-and-trust-boundaries.md), [ADR 0134](0134-no-telemetry-and-an-offline-switch.md)

## Context
ADR 0142 pins each checked ACP adapter in `crates/silt-acp/registry-snapshot.json` so untested adapter releases cannot break steering or session control. On a machine with agent CLIs already installed, that left each major agent behaving differently:

- **Claude Code** (`claude-agent-acp`) and **Codex** (`codex-acp`) run the CLI bundled inside their pinned adapters, so updating the `claude` or `codex` binary on `PATH` does not reach Silt threads unless `CLAUDE_CODE_EXECUTABLE` or `CODEX_PATH` is set.
- **Google Antigravity** always preferred the installed `agy acp` on `PATH` over the pinned registry download, without checking its version against ADR 0142.
- **GitHub Copilot** always ran the pinned `npx @github/copilot@… --acp` package, never an installed `copilot` binary.
- **Qudiks** has no bundled build and always runs the installed `qudiks` through `codex-acp` via `CODEX_PATH`, also without a version check.

Running an installed CLI directly or via an adapter's override variable is useful for people who want Silt threads and terminal sessions on the same binary, and prepares for driving Claude Code and Codex through their own protocols (#1016). Letting Silt update an installed CLI in place requires both a clear rule for which CLI a thread runs and a version guard so unchecked jumps cannot silently break Silt.

## Decision
1. **A per-agent CLI source setting: Bundled or Installed.** Each major agent (Claude Code, Codex, GitHub Copilot, Google Antigravity and Qudiks) chooses between **Bundled** and **Installed** in `$SILT_HOME/agent-clis.json`, edited in Settings › Updates:
   - **Bundled** (the default, keeping ADR 0142): the version Silt pinned and checked — the adapter's bundled CLI for Claude Code and Codex, the pinned `npx` package for Copilot, and the pinned download for Antigravity. Updates come from Silt's pin bumps (#314), so Silt offers no CLI update.
   - **Installed**: the CLI on this machine's `PATH`. For Claude Code and Codex, Silt points the pinned adapter at it via `CLAUDE_CODE_EXECUTABLE` or `CODEX_PATH`. For Copilot and Antigravity, Silt runs the CLI's own ACP subcommand (`copilot --acp`, `agy acp`). Qudiks is always **Installed**, as it has no bundled build.
2. **Checked CLI version ranges next to the pins.** `crates/silt-acp/registry-snapshot.json` carries a `checked_clis` table naming a `min` and `max` (highest checked) CLI version for each major agent, maintained alongside the pins (#314). When an agent runs in **Installed** mode, Silt checks the installed CLI's version:
   - **below `min`**: refuse to start and say which version to update to (for example, `claude-agent-acp` 0.109.0 requires Claude Code 2.1.327 or newer);
   - **above `max`**: allow starting, and mark the agent `"Not checked by Silt yet."` in the agent picker, matching unverified registry agents in ADR 0142.
3. **Confirmed native CLI updates in Installed mode only.** For Claude Code, Codex, Antigravity and Qudiks, when the agent is in **Installed** mode and its native installer is detected (leaving Homebrew, npm and unattributable installs to manual updates), New thread checks the vendor's release feed under the machine's **Check for updates** network switch (ADR 0134):
   - **Capped at `max`**: the update offer goes up to the agent's highest checked version, never above it. If the installed CLI is already at or above `max`, Silt reports it current.
   - **Explicit confirmation and isolation**: choosing an agent never installs an update. Confirming the review dialog rechecks the exact offer, holds a per-agent lock that blocks new launches of that agent while updating, runs `<cli> update` with a cleared allow-listed environment and a bounded timeout whose expiry kills the process group, captures the tail of `stderr` on failure for retry, and verifies the post-update version is at or above the offered version.
   - **Local machine only**: `GET`/`POST /api/agents/{agent}/update` and `GET`/`PUT /api/agent-clis` are refused to LAN clients and absent from the hosted server.

## Consequences
- Every major agent follows the same rule: **Bundled** by default, **Installed** by explicit choice (except Qudiks, which is always Installed). Antigravity no longer silently overrides the pinned registry download when `agy` is on `PATH`.
- Updating an installed CLI from New thread directly affects the next Silt thread for that agent, and stops at Silt's highest checked version until #314 bumps the range.
- A person running an older installed CLI gets a clear refusal naming the minimum version before an adapter fails mid-session; a person running a newer CLI than Silt has checked can still run it with the same unverified notice as public-registry agents.
- The setting and `checked_clis` ranges carry over unchanged when #1016 moves Claude Code and Codex off ACP adapters onto their own protocols.
