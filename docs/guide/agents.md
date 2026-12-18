# Your agents

Silt runs the coding agents you already use, signed in as you sign them in, and an agent of its own on a model this machine runs. Each gets the same controls in Silt, and more than it has alone. This page covers which agents run, what Silt gives each of them, where they differ, running them from a terminal, several agents in one project, and moving a thread between them.

## Which agents
| Agent | In the app | In a terminal |
|---|---|---|
| Claude Code | yes | `silt claude` |
| Codex | yes | `silt codex` |
| Qudiks | yes, when `qudiks` is installed | `silt qudiks` |
| Gemini CLI | yes | `silt gemini` |
| Antigravity CLI | yes, as `agy acp` | `silt agy` |
| OpenCode | yes | `silt opencode` |
| GitHub Copilot CLI | yes | `silt copilot` |
| Silt (local model) | yes | |
| Any ACP agent | from the registry, or your own | |

In the app, the agent chip under the prompt box picks one, with its model and how hard it thinks, and lists the agents installed on the machine the thread runs on:
- **The ACP registry's agents**, such as Claude Code, Codex, Gemini CLI, OpenCode and GitHub Copilot CLI, through their ACP adapters, and dozens of other agents the registry lists. OpenCode also runs on your own API key for any provider, including local models. Each runs at the version Silt checked it at, from a copy of the registry built into Silt, rather than the newest the registry lists; agents only the public registry lists, refreshed daily, are offered too, marked **Not checked by Silt yet**. Agents distributed through `npx` or `uvx` need those commands; binary ones are downloaded once and checked against their checksum. The picker lists only the ones installed on the machine: those whose CLI is on the daemon's `PATH` (`claude` for Claude Code, `codex`, `gemini`, `opencode`, …) and binary ones downloaded already. In **Settings › Updates**, you can choose per agent whether Claude Code, Codex, GitHub Copilot and Google Antigravity run their **Bundled** (pinned) version or the **Installed** CLI on `PATH`; **Bundled** is the default. In **Installed** mode, Silt checks the CLI's version against its checked range — refusing versions below the minimum, and marking versions above the highest checked **Not checked by Silt yet**. [Qudiks](https://github.com/viterkim/qudiks), the Codex fork, has no bundled build and always runs the installed `qudiks` through Codex's adapter with `CODEX_PATH`, so it works with the provider you set it up with, such as GitHub Copilot.
- **Silt (local model)**, Silt's own agent, on a model this machine runs with llama.cpp: download one in Settings › Local models or with `silt model pull`. In Chat mode it only talks; its other modes give it tools to read, search, edit and write files and run commands in the project, asking as the preset says. What you send it stays on this machine. Claude Code runs on a local model too: choose `local:<name>` in its model setting, or run `silt claude --model local:<name>`.
- **Your own**, from `agents.json` in Silt's data directory (`~/.local/share/silt` unless `SILT_HOME` is set):
  ```json
  [{"id": "my-agent", "name": "My agent", "command": "/usr/local/bin/my-agent", "args": ["--acp"], "env": {"MY_AGENT_MODE": "fast"}}]
  ```

Agents get only part of the daemon's environment:
- what tools need, such as `PATH`, `HOME` and the locale, plus proxy and certificate settings;
- their own vendor's variables: `ANTHROPIC_*` for Claude, `OPENAI_*` for Codex, and `QUDIKS_*` besides for Qudiks, `GEMINI_*` and `GOOGLE_*` for Gemini, and `AGY_*` and `ANTIGRAVITY_*` besides for Antigravity, `GITHUB_*` and `GH_*` for Copilot.

To give agents more, list the variable names in `agent-env` in Silt's data directory, one per line. A custom agent can also name them in `"pass_env": [...]` in `agents.json`. Start the daemon (`silt daemon stop`, then any `silt` command) with the keys the agents need.

Agents the registry distributes as binaries are checked against the registry's checksum before they run. One without a checksum is refused unless `SILT_ALLOW_UNVERIFIED_AGENTS=1` is set.

A workspace decides which of these its threads may run ([Workspaces](workspaces.md)).

## What Silt gives every agent
Whichever agent a thread runs, Silt gives it:
- **The same controls:** the composer, five permission presets with Plan and Auto, steering and queueing, questions, a sign-in card, and the same review of its changes ([Working with an agent](working-with-agents.md), [Reviewing an agent's changes](review.md)).
- **Its whole history,** before and after compaction, through Silt's MCP tools, with the threads it was forked from and who else is changing a path ([History tools](#history-tools)).
- **Your repository's skills and rules,** for agents that don't read them themselves ([Skills and rules](#skills-and-rules)).
- **Auto,** for agents without an auto mode of their own: a judge checks each command ([Auto for every agent](auto.md)).
- **Other agents:** it hears which agents work in the project and can message them ([Several agents in one project](#several-agents-in-one-project)), and can ask an agent on another harness or model for part of its work ([Agents asking other agents](asking-agents.md)).
- **Artifacts, deep research and computer use:** pages and documents beside the conversation ([Artifacts](artifacts.md)), cited reports ([Deep research](deep-research.md)), and a desktop to see and drive, in each model's own format ([Computer use](computer-use.md)).
- **Silt's sandbox,** where a workspace or the thread asks for it, without your credentials ([Silt's sandbox](sandbox.md)).
- **Usage and cost,** counted the same way across agents ([Usage and cost](usage.md)).

### Where agents differ
Silt offers each of these to every agent, but how far an agent takes them depends on it:
- **Steering mid-turn:** Claude Code, Codex, Copilot and OpenCode hear a prompt sent while they work in the same turn; other agents queue it, and **Steer now** cancels their turn.
- **Auto:** Claude Code uses its own auto mode; for the others, Silt's judge checks each command.
- **Skills:** Claude Code and Copilot read them natively; the others get them in their instructions and through Silt's tools.
- **Built-in computer use:** Claude Code and Copilot have their own, which a workspace can choose instead of Silt's; the others get Silt's.
- **Continuing in another agent:** see [Moving a thread to another agent](#moving-a-thread-to-another-agent).

## From a terminal
Prefer the terminal? Run your agent CLI through Silt in a clone, with the command in [the table above](#which-agents), and work as usual. `silt run <agent>` does the same for any of them. Arguments after the command go to the agent. With `--isolated`, the agent works in a managed checkout instead of the current one.

Silt records the session as the agent writes it, and every file edit, credited to the tool call or the person that made it. To record a session you started without Silt, run `silt track` in its directory.

Recording doesn't need the daemon. Without one, the agent's hooks record in their own process, and the session is pushed to the server with `silt sync --once` when the agent stops. A daemon, started by any `silt` command or kept running by `packaging/systemd/silt-daemon.service`, also pulls others' work in the background.

The agent needs no setup. Silt passes it hooks, its MCP server and instructions for this run only, in each agent's own way of configuring a run, and leaves your agent's configuration as it was.

`silt tui` shows your threads and chats in the terminal too ([The terminal UI](tui.md)).

## Updating an agent CLI

In **Settings › Updates**, Claude Code, Codex, GitHub Copilot and Google Antigravity default to **Bundled** (Silt’s pinned version, updated with Silt), while Qudiks always runs its **Installed** CLI. When an agent is set to **Installed**, **New thread** on this machine checks for a newer release of Codex, Antigravity, native Claude Code or Qudiks up to Silt’s highest checked version, unless you’ve turned off [update checks](network.md#checks-for-updates). You can start a thread without waiting for the check or installing the update.

Choose **Update available** to review the machine, launcher and versions. Silt runs the CLI’s own command only after you confirm:

- `codex update` is offered for standalone Codex installations (leaving Homebrew, npm and Cargo installs to their package managers) and may update and restart Codex’s managed background server for terminal sessions; running Silt threads use their own stdio app-server and are left alone.
- `agy update` updates the Antigravity CLI that Silt runs as `agy acp` in Installed mode.
- `claude update` follows the `latest` or `stable` channel in Claude Code’s settings and is skipped when auto-updates are disabled via `DISABLE_AUTOUPDATER`, `CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC` or `DISABLE_UPDATES` (in the environment or Claude’s `settings.json`). Silt offers this for native installations; package manager installations update through their package manager.
- `qudiks update` is available for the standard Linux x86_64 installation. [Qudiks’s updater](https://github.com/Viterkim/qudiks/blob/0.0.15/README.md#update) replaces even a source build and **turns off approval prompts and sandboxing by default**. This affects terminal runs too. Silt still applies your workspace rules. If the launcher reports `0.0.0`, **Review update** offers the checked release without claiming it’s newer.

Silt keeps your draft, captures error output if the updater fails, verifies the launcher reports at least the offered version before reporting success, and leaves running agents alone. Your next thread runs the updated CLI.

## Several agents in one project
Agents working in one project on this machine are told about each other, whether they share a clone or each has its own checkout.

When an agent starts, Silt tells it which other agents are working in the project. For each one it says:
- its thread;
- where it works: your working tree, its own checkout, or another clone;
- what it was asked;
- the files it edited last;
- whether it's working or waiting for you.

The agents already there hear that a new one started.

Agents can then coordinate through two of Silt's tools:
- `silt_agents` lists the other agents again.
- `silt_message` sends one of them a message, such as which files it's about to change. A busy agent gets the message after its next tool call. One waiting for you gets it with your next prompt.

Silt tells the agents that these messages come from another agent, not from you. Nothing is shown in your terminal. A second `silt claude` in a busy clone starts as usual.

An agent can also hand part of its work to an agent on another harness or model, such as a review by Antigravity: see [Agents asking other agents](asking-agents.md).

### Two agents in one clone
Each agent started in a clone gets its own thread, even while another agent works there. Every edit goes into each of those threads, as the files on disk are the same:
- In the thread of the agent that made it, it's credited to that agent's tool call.
- In the other threads, `silt show` lists it as "✎ by another agent", naming the agent and its session.
- When both agents have a tool call open and nothing says which of them made an edit, such as an edit by a shell command, it's listed as "✎ by one of these agents".

`silt diff --hide-others`, or **Hide other agents' changes** in the web UI, leaves the other agents' edits out of a thread's diff. A pull request is made of the clone's commits, so it carries both agents' work. To keep two agents' work apart all the way to their pull requests, run one with `--isolated`.

## Moving a thread to another agent
`--agent` on `silt resume` or `silt fork` continues a thread in another agent:

```sh
silt resume <thread> --agent codex
```

- **Claude Code, Codex, Qudiks, Gemini CLI and Copilot** get a session of their own, translated from the conversation. Tool calls become text, as the other agent has other tools, and thinking is left out.
- **OpenCode** starts a new session, primed with the end of the conversation. It reads the rest with Silt's history tools.
- **Antigravity CLI** resumes its own conversation on the machine that ran it. Anywhere else, in a fork, or coming from another agent, it starts a new conversation primed the same way, as agy resumes only from its own store, which Silt can't write.

[Qudiks](https://github.com/viterkim/qudiks) is a fork of Codex that also runs on GitHub Copilot, OpenAI API credits or a local OpenAI-compatible server. Silt records its sessions as Codex's, from `$QUDIKS_HOME`, else `$CODEX_HOME`, else `~/.qudiks`, the order Qudiks reads them in. Its provider flags pass through, as in `silt qudiks --github`. Without `QUDIKS_HOME`, a `CODEX_HOME` you set is shared by both, and `silt import` lists the sessions there as Codex's: nothing in a session says which of the two wrote it. Its installer turns off approvals and the sandbox; a workspace that doesn't allow skipping them turns both back on for runs through Silt. The web UI and the desktop app run it too, through Codex's ACP adapter ([Live collaboration and agents](live-and-agents.md)).

Antigravity CLI is what Google moved most Gemini CLI users to in June 2026; Gemini CLI still works with a paid API key or a Gemini Code Assist licence. `silt agy` runs agy with a `.gemini` of the run's own, through its `--gemini_dir`, that links everything to yours and adds Silt's MCP server and instructions. Silt runs the unmodified `agy` binary through its supported ACP and headless CLI interfaces—explicitly permitted under Clause 6 of [Google's Antigravity Additional Terms](https://antigravity.google/terms/)—and never reads or reuses Antigravity's OAuth tokens directly. Under those Terms, do not share or pool personal Google accounts across users or rotate multiple consumer accounts on one machine.

## History tools
Every agent run through Silt gets Silt's MCP server. Its tools search and read the thread's whole history, before and after compaction, the threads it was forked from, and other threads. They also find which prompt changed a file, and who else is changing a path. [History and search](history-and-search.md) lists them.

## Skills and rules
Silt hands each agent your repository's skills and rules, as far as the agent doesn't read them itself.
- **Skills** are found in `.silt/skills`, then `.agents/skills`, then `~/.agents/skills`. A name found earlier wins.
  - Claude Code and Copilot get them natively.
  - The others get them in their instructions, with the `silt_skills` and `silt_use_skill` tools.
  - Skills marked user-invocable show as slash commands, through MCP prompts.
- **Rules** come from the repository's first rules file: `AGENTS.md`, `AGENT.md`, `CLAUDE.md`, `GEMINI.md`, `.rules`, `.cursorrules`, `.windsurfrules`, `.clinerules` or `.github/copilot-instructions.md`. Nested `AGENTS.md` files on the way to the working directory, and `~/.agents/AGENTS.md`, are added too.

## Preparing a checkout
A managed checkout, from `silt resume`, `silt fork` or `--isolated`, starts with only what git has. Two files in the repository set it up, with `.silt/` in place of `.agents/` taking precedence:
- **`.agents/linked`** lists git-ignored paths, such as `node_modules` or `.env`, to share between the clone and its checkouts. The shared copy is kept in Silt's data dir, and is seeded once from the clone.
- **`.agents/prepare`** is a script run in the checkout before the agent starts, in your terminal. When the thread's script differs from the one in your clone, as a teammate's fork's may, Silt shows it and asks before running it, once per version. It gets `SILT_THREAD`, `SILT_CHECKOUT` and `SILT_SOURCE` in its environment.

Your own clone, used with `--here`, is left as it is.

## Secrets
Files follow git: what you would commit is synced as it is, so keep secrets out of tracked files as you would for git, for example in a git-ignored `.env`. The conversation is different, because agents read your environment and print what they find. Before a message, tool call or transcript leaves your machine, Silt replaces:
- values of environment variables whose names contain `KEY`, `TOKEN`, `SECRET`, `PASSWORD` or the like;
- values listed in the `secrets` file in Silt's data directory, one per line (`#` starts a comment);
- tokens in well-known formats, such as GitHub's `ghp_…` and Anthropic's `sk-ant-…`.

The replacements name the secret by a short hash (`[REDACTED:<id>]`), keyed with a key that never leaves the machine, so nobody can test a guess against it. They stay in place everywhere, including on your own machines. A machine keeps redacting a secret it has redacted once, even after it leaves the environment.

[Data protection](data-protection.md) covers the rest of what Silt keeps and sends.
