# Getting started

Silt keeps your coding agent's sessions, the conversation and the code, so that you can pick them up anywhere. Continue a thread on another machine, fork it to try something else, offer the fork back as a merge request, and search everything any agent ever said, before and after it compacted its context.

You keep using your own agent CLI. Claude Code, Codex, Qudiks, Gemini CLI, Antigravity CLI, OpenCode and GitHub Copilot CLI all work. Silt records underneath: every message, tool call and file edit, as a thread. Threads sync through a server you host yourself. You can also keep them on your own machine.

## Start
1. Install the `silt` binary on each machine. There's no stable release yet. The [nightly release](https://github.com/Urcra/silt/releases/tag/nightly) has `main` built each night for Linux, macOS and Windows, with the desktop app; nothing in it is signed yet. Or build it with Cargo, which works everywhere Rust does and updates the same way:

   ```sh
   cargo install --locked --git https://github.com/Urcra/silt silt-cli
   ```

   That builds the web UI and the plugins Silt ships too, so it needs Rust 1.99 or newer with the `wasm32-unknown-unknown` and `wasm32-wasip2` targets (`rustup target add wasm32-unknown-unknown wasm32-wasip2`), and Node.js 22 or newer with pnpm (`corepack enable pnpm`, or `npm install -g pnpm`). With `SILT_SKIP_WEB_BUILD=1` it builds `silt` without the web UI, and with `SILT_SKIP_PLUGIN_BUILD=1` without the shipped plugins.

   After updating, `silt daemon restart` starts the new daemon, once agents the web UI started finish their turns, or at once with `--now`. Settings › Daemons does the same from the web UI, and says when a daemon still runs a build that was installed over. Update every machine and the server together when the changelog says the protocol changed.

   A nightly build says when a newer nightly is out: the sidebar shows **Update**, and Settings › Updates lists the new commits and links to the downloads. Built from a clone of your own with `just install`, Silt is a dev build and updates itself: when `main` moves past your build, the sidebar shows **Update**, and Settings › Updates lists the new commits, fast-forwards your clone's `main`, runs `just update` there and shows each step. The daemon restarts on the new build once no agent is mid-turn, or at once with **Restart now**, and the desktop app asks for a relaunch when its code or the web interface changed. `silt update` does the same in a terminal, and `silt update --check` only says whether an update is out. It leaves a clone alone if the branch changed or tracked files have uncommitted changes.

   Dev builds follow `main` by default. To follow another branch, set its Git upstream and opt in locally. For example, on a clean `personal` branch tracking a trusted fork, run `git config --local branch.personal.siltUpdate true` and build with `just install`. Updates fetch that branch's Git upstream and only fast-forward. The update runs code from that upstream on your machine. You can also turn **Allow updates from this branch** on or off under **Settings › Updates** on the machine that runs Silt. The switch leaves Git’s remote and branch unchanged.

   In **Settings › Updates**, choose **Edit source** to enter a GitHub repository (`owner/repository`) and branch. **Save source** verifies the branch over HTTPS. This choice applies to updates for the current local branch only. It leaves Git pull and push settings alone. Choose **Use Git tracking** in the editor to restore them as the source. Updates can only fast-forward the installed checkout. **Restart daemon** waits for active turns to finish and confirms the running version when the daemon returns. If the window still shows the old interface, choose **Relaunch desktop**. Your agents keep running.

   For a custom GitHub source, **Upstream** compares the published branch with `Urcra/silt`’s `main` during update checks. The sidebar shows how many upstream commits your branch lacks. Select that count to open Updates, then **View differences** to compare on GitHub. You can be up to date with your fork while it is behind Silt. Bring changes into the fork separately.
2. Bring in the sessions your agents already have on disk: `silt import`. Each becomes a thread kept on this machine, and `silt search "<words>"` finds them right away. See [Import your history](import.md).
3. In a clone of your repository, run your agent through Silt: `silt claude`, or `silt codex`, `silt gemini` and so on. Work as usual.
4. See what was recorded with `silt log` and `silt show <thread>`, or open the web UI with `silt open`.

To share threads between machines and people, set up a server: see [Self-hosting](../self-hosting.md). Then sign each machine in with `silt auth login --server <url>`.

## Guides
- [Import your history](import.md)
- [Hand off a thread to another machine](handoff.md)
- [Forks and merge requests](forks-and-merge-requests.md)
- [History and search](history-and-search.md)
- [Your agents](agents.md)
- [Agents asking other agents](asking-agents.md)
- [Deep research](deep-research.md)
- [Auto for every agent](auto.md)
- [Windows and WSL](windows.md)
- [Running Silt on NixOS](nixos.md)
- [Machines over SSH](machines.md)
- [What Silt sends over the network](network.md)
- [The web UI](web-ui.md)
- [The terminal UI](tui.md)
- [Themes](themes.md)
- [Live collaboration and agents from the web UI](live-and-agents.md)
- [Sharing and who sees what](sharing.md)
- [The hosted app, phones and notifications](hosted-app-and-phones.md)
- [Work with several servers, or keep a project on one machine](servers.md)
- [Workspaces: work and personal projects apart](workspaces.md)
- [Multi-repo projects: one thread across several repositories](multi-repo-projects.md)
- [Plugins: what sandboxed agents reach through Silt](plugins.md)
- [Writing a plugin](writing-plugins.md)
- [Silt's sandbox: what it protects, and what it doesn't](sandbox.md)
- [Computer use: agents that see and drive a desktop](computer-use.md)
- [Local models: agents on a model this machine runs](local-models.md)
- [Record cloud sessions](cloud.md)
- [Git notes, blame, pull requests and the Agent SDK](git-and-forges.md)
- [Self-hosting a server](../self-hosting.md)
- [Command-line reference](../reference/cli.md)

## When Silt is slow or stuck
The daemon logs where its time goes: how long it took to start, step by step, every turn that held it up and what part of it did, and once a minute while it's busy, how busy it was. Settings › Logs shows how its latest start went and its warnings, and **Download a report** saves the same report as the command below, even while the daemon is stuck. `silt daemon logs` shows its last run as text. `silt daemon logs --report` writes a zip of its last three runs to attach to an issue or hand to an agent to look into, with your home directory, the data dir and your user name replaced; it works while the daemon is stuck. The log holds paths, thread ids, timings and errors, not what agents said or the files' contents; look the report over for project paths you'd rather not share. The log keeps at most 80 MB and nothing older than 30 days. [Contributing](../contributing.md) says what its lines mean.

## Working on Silt
- [How Silt is built](../architecture.md)
- [Contributing](../contributing.md)
