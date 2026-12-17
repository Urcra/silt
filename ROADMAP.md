# Roadmap

Where Silt is going, in milestones. Each open milestone has its issues on GitHub, under [milestones](https://github.com/Urcra/silt/milestones).

## Direction
Silt is a control plane for coding agents:
- **Any agent, one place:** the agents you already use, or a model on your machine, with the same controls, and a thread can move between them.
- **More from every agent:** what Silt adds is offered to every agent, not to one vendor's.
- **Sandboxed, under your rules:** workspaces and orgs decide which agents run, how freely, and what they reach.
- **Your data stays yours:** no telemetry, no Silt service, servers you host, local models.
- **Pick up anywhere:** handoff between machines, forks with their conversation, merge requests, and full history across compaction.

The desktop app comes first; running an agent CLI through Silt in a terminal is another way in. Live multiplayer comes last.

## Now
- **M18: Performance.** Recording, starting, syncing and the UI keep up with real-sized history, held to budgets the gate checks.
- **M21: Desktop app.** The app runs every backend and machine already; next are packages and signed updates, a tray, native notifications and its own end-to-end tests.
- **M27: The standard agent workspace.** Starting, steering and reviewing any agent's work in one layout, on every screen.
- **M29: Workspaces.** Personal and work projects on one machine, each with its own server, defaults and rules an org can set, and sensitive projects next.
- **M31: Local models.** Silt runs a local model for its own agent and for Claude Code, and a Local only workspace keeps everything on the machine.
- **M36: Agents ask other agents.** An agent on one harness and model asks an agent on another, and agents in a project see and message each other; next, across machines.
- **M37: Computer use.** Agents see and drive a sandboxed virtual desktop per thread, or your own app by app, each model family in its own format; next, a window manager, Wayland and Windows.

## Next
- **M22: Capture you can rely on.** An agent CLI's format change shows up in CI before anyone hits it, and never costs a session.
- **M28: Windows,** natively and in WSL, then **M25: macOS**. Nightly builds exist for every platform; stable releases come once each is checked and signed.
- **M26: Cloud sessions.** Sessions in Claude Code's, Codex's and Antigravity's own clouds start from Silt and reach your machines like any other, through each person's own CLI.
- **M32: Sandboxed agents and plugins:** what's left of Silt's sandbox, such as Landlock, Seatbelt on a real Mac and heavier backends.
- **M35: Plugin marketplace.** Finding, installing and updating plugins others publish.
- **M38: Terminal UI.** `silt tui` has threads, chat, asks, new threads and forks; review, merge requests, search and hand off come next ([#615](https://github.com/Urcra/silt/issues/615)).

## Done
- **M0–M4:** the CRDT, local capture, a self-hosted server with handoff, and forks with merge requests.
- **M5–M8:** history and search, more agents, accounts and orgs, and live collaboration with agents started from the web UI.
- **M9–M10:** hardening after a review of the whole code, and capture that needs no daemon.
- **M11–M17:** the web UI: an agent workspace, projects and review, a hosted app and phones, the history graph, and several servers per machine.
- **M19–M20, M23–M24:** docs for people and agents, the web UI as designed, importing your history from day one, and git and forge interop.
- **M30, M33–M34:** artifacts, themes and plugins.
- **Along the way:** a server is one org, the daemon's two sides, Auto for every agent, deep research, and usage and cost across agents.
