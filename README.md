# Silt

An open-source, self-hostable control plane for your coding agents. Run Claude Code, Codex, Gemini CLI, Antigravity CLI, OpenCode, GitHub Copilot CLI or a model on your own machine from one desktop app, with the same controls for each, in a sandbox you set the rules for, and with your data on machines you own.

- **Any agent, one place.** One composer, one set of permissions, one review and one history, whichever agent you pick. Switch a thread to another agent and it carries the conversation with it.
- **More from every agent.** Silt gives each agent history that survives compaction, your repository's skills and rules, Auto mode, other agents to ask for a review or the tests, deep research, artifacts, computer use and usage and cost across all of them.
- **Sandboxed, under your rules.** Agents can run in Silt's sandbox without your credentials or a way into production. Workspaces, and your org's policy, decide which agents run, how freely and what they reach.
- **Your data stays yours.** No telemetry, no Silt service, servers you host, an offline switch and local models.
- **Pick it up anywhere.** Stop on your laptop and continue at your desk, with the same code and the agent's own session. Fork a teammate's half-finished work with its whole conversation and send it back as a merge request.

## Your data is yours
- **No telemetry, now or in the future.** Silt collects no usage data, analytics or crash reports. There is no Silt service to send them to.
- **You own all of it.** Threads, code and conversations live on your machines and on the servers you run. Silt never sends them to a third party.
- **It works fully offline.** Turn on Offline in Settings › Network, or set `SILT_OFFLINE=1`, and Silt connects only to your own servers. A project kept on one machine needs no server at all.
- **What leaves is what your agent sends its model provider:** Claude Code to Anthropic, Codex to OpenAI, and so on, through their own CLIs, SDKs and ACP. A workspace can allow only the agents your agreements cover, and with a [local model](docs/guide/local-models.md) in a Local only workspace, the conversation never leaves your machine.

[What Silt sends over the network](docs/guide/network.md) lists every connection Silt makes, and [Data protection](docs/guide/data-protection.md) covers where data lives, who processes it, and erasing it.

> **Status: alpha.** Silt is usable by people and small teams that run their own server. There's no stable release yet, only nightly builds, and its sync protocol still changes: when it does, every machine and the server need updating together (the changelog says when).
>
> **Platforms:** Linux and WSL 2 are what it's built and tested on most. Windows and macOS are built each night and checked by CI on every pull request, but have had less use on real machines. Silt's sandbox and computer use's virtual desktop are Linux only for now; macOS's sandbox is written but untried.

## Install
Download the desktop app from the [nightly release](https://github.com/Urcra/silt/releases/tag/nightly): an AppImage, deb or rpm on Linux, a dmg on macOS, an installer on Windows. It carries the `silt` binary inside it. Nothing is signed yet, so macOS and Windows warn the first time.

Or build `silt` with Cargo, which works everywhere Rust does. It builds the web UI and the plugins Silt ships too, so you need:
- Rust 1.99 or newer, with the `wasm32-unknown-unknown` and `wasm32-wasip2` targets: `rustup target add wasm32-unknown-unknown wasm32-wasip2`;
- Node.js 22 or newer, with pnpm: `corepack enable pnpm`;
- git.

```sh
cargo install --locked --git https://github.com/Urcra/silt silt-cli
```

[Install and update](docs/guide/install.md) has the rest, including the desktop app from a clone.

## Five minutes with Silt
1. Open the desktop app, or run `silt open` for the same UI in your browser.
2. The first time, it lists the folders where your agents already ran sessions. Pick one as a project, and import those sessions if you like.
3. Under the prompt box, pick an agent, its model and a permissions preset, then say what to work on. The agent's thinking, commands and edits show as it works, and its changes open beside the conversation for review.

**From a terminal.** Your agent CLI works too, run through Silt in any clone, with the same threads and history:

```sh
silt claude          # or silt codex, silt gemini, silt agy, silt opencode, silt copilot
silt log             # your threads
silt show <thread>   # its conversation, and the files each tool call changed
```

To carry a thread to another machine or a teammate, run a server ([Self-hosting](docs/self-hosting.md) takes about ten minutes). Then sign each machine in, and pick the thread up there:

```sh
silt auth login --server https://silt.example.com
silt resume <thread>   # your own thread, on another machine
silt fork <thread>     # someone else's, or a different direction for yours
```

The [guide](docs/guide/index.md) covers the rest.

## How it fits together
- **The app.** The desktop app shows the web UI of this machine's daemon, and of your other machines: WSL distributions and machines over SSH. `silt open` shows the same UI in a browser, and a server serves it as a hosted app for phones.
- **The daemon** runs on each machine. It starts agents over the Agent Client Protocol, gives each the same permission presets and Silt's tools, and runs it in Silt's sandbox where a workspace asks for it, with a gateway that adds credentials the agent never holds and plugins for what it reaches beyond.
- **The terminal.** `silt claude` and the like run your agent CLI with hooks that record it into the same threads. Recording works with or without the daemon.
- **The log.** Each thread and its forks share one log of deltas: file edits on an Eg-walker-style text CRDT, the agent's session lines kept verbatim, commits, merges and comments. It's what lets a thread move between machines, agents and people.
- **The server**, when you run one, keeps every family it's sent, with accounts, the org's policy, search, the inbox and a git mirror.

It's a Rust workspace of about forty crates: pure ones with no I/O, which also build for the browser, shell ones around them, and the daemon, the server and the `silt` binary wiring them together. The web UI is React, Vite and TypeScript, embedded in the binary, and the desktop app is Tauri 2. [How Silt is built](docs/architecture.md) goes through every crate, with the decision behind each part.

## Read on
- [The guide](docs/guide/index.md): working with agents, the sandbox and workspaces, data protection, handing off, forks and merge requests, history and search, and running a team.
- [Self-hosting](docs/self-hosting.md): from a fresh Linux machine to a team exchanging forks.
- [Command-line reference](docs/reference/cli.md).
- [Contributing](CONTRIBUTING.md): building, the gate, tests and the development loops.
- [Security](SECURITY.md): reporting a vulnerability, and the known limitations.
- [Code of conduct](CODE_OF_CONDUCT.md).
- [How Silt is built](docs/architecture.md).
- [ROADMAP.md](ROADMAP.md): what's done and what's next.

## License
[AGPL-3.0](LICENSE), except the plugin SDK and the crates under it (`silt-plugin-api`, `silt-plugin`, `silt-access`, `silt-plugin-test`, `silt-plugin-host`) and the plugin template, which are MIT so plugins can be under any licence. See [NOTICE](NOTICE) for third-party attributions.
