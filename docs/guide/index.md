# Getting started

Silt is a control plane for your coding agents. It runs the agents you already use, and models on your own machine, from one desktop app: each gets the same controls, more abilities than it has alone, a sandbox under your rules, and a history that follows it to your other machines and to your team. Your data stays on machines you own.

Claude Code, Codex, Qudiks, Gemini CLI, Antigravity CLI, OpenCode, GitHub Copilot CLI and any agent that speaks ACP all work, signed in as you sign them in. Threads sync through a server you host yourself, or stay on your own machine.

## Start
1. **Install** the desktop app from the [nightly release](https://github.com/Urcra/silt/releases/tag/nightly), or `silt` with Cargo: see [Install and update](install.md).
2. **Open it.** The first time, it lists the folders where your agents already ran sessions. Pick one as a project, and import those sessions so search covers them from day one ([Import your history](import.md)).
3. **Start a thread.** Pick an agent, its model and a permissions preset under the prompt box, then say what to work on ([The workspace](web-ui.md), [Working with an agent](working-with-agents.md)).
4. **Review** what it changed beside the conversation, and send comments back as one prompt ([Reviewing an agent's changes](review.md)).

**From a terminal.** `silt claude`, `silt codex` and the others run your agent CLI through Silt in any clone, with the same threads; `silt log` and `silt show <thread>` read them back, and `silt tui` shows them ([Your agents](agents.md#from-a-terminal)).

To share threads between machines and people, set up a server: see [Self-hosting](../self-hosting.md). Then sign each machine in with `silt auth login --server <url>`.

## Guides
**Start**
- [Install and update](install.md)
- [The desktop app](desktop.md)
- [Import your history](import.md)

**Working with agents**
- [Your agents](agents.md)
- [The workspace](web-ui.md)
- [Working with an agent](working-with-agents.md)
- [Reviewing an agent's changes](review.md)
- [Auto for every agent](auto.md)
- [Artifacts](artifacts.md)
- [Agents asking other agents](asking-agents.md)
- [Deep research](deep-research.md)
- [Computer use: agents that see and drive a desktop](computer-use.md)
- [Local models: agents on a model this machine runs](local-models.md)
- [Usage and cost](usage.md)
- [The terminal UI](tui.md)

**Safe by default**
- [Silt's sandbox: what it protects, and what it doesn't](sandbox.md)
- [Workspaces: work and personal projects apart](workspaces.md)
- [Multi-repo projects: one thread across several repositories](multi-repo-projects.md)
- [Plugins: what sandboxed agents reach through Silt](plugins.md)
- [What Silt sends over the network](network.md)
- [Data protection](data-protection.md)

**Across machines and people**
- [Hand off a thread to another machine](handoff.md)
- [Forks and merge requests](forks-and-merge-requests.md)
- [History and search](history-and-search.md)
- [Work with several servers, or keep a project on one machine](servers.md)
- [Sharing and who sees what](sharing.md)
- [The hosted app, phones and notifications](hosted-app-and-phones.md)
- [Machines over SSH](machines.md)
- [Live collaboration](live-and-agents.md)
- [Record cloud sessions](cloud.md)
- [Git notes, blame, pull requests and the Agent SDK](git-and-forges.md)
- [Self-hosting a server](../self-hosting.md)

**Make it yours**
- [Themes](themes.md)
- [Writing a plugin](writing-plugins.md)

**Platforms**
- [Windows and WSL](windows.md)
- [Running Silt on NixOS](nixos.md)

**Reference**
- [Command-line reference](../reference/cli.md)

## When Silt is slow or stuck
The daemon logs where its time goes: how long it took to start, step by step, every turn that held it up and what part of it did, and once a minute while it's busy, how busy it was. Settings › Logs shows how its latest start went and its warnings, and **Download a report** saves the same report as the command below, even while the daemon is stuck. `silt daemon logs` shows its last run as text. `silt daemon logs --report` writes a zip of its last three runs to attach to an issue or hand to an agent to look into, with your home directory, the data dir and your user name replaced; it works while the daemon is stuck. The log holds paths, thread ids, timings and errors, not what agents said or the files' contents; look the report over for project paths you'd rather not share. The log keeps at most 80 MB and nothing older than 30 days. [Contributing](../contributing.md) says what its lines mean.

## Working on Silt
- [How Silt is built](../architecture.md)
- [Contributing](../contributing.md)
