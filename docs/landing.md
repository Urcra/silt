# Run any coding agent. Keep everything it does.

Silt runs Claude Code, Codex and the other agents you use from one desktop app. Each thread keeps its files, its conversation and the agent's session together, so you can move it to another machine, fork it, and merge it back.

[Download the nightly](https://github.com/Urcra/silt/releases/tag/nightly) · [Read the guide](guide/index.md)

## What changes when an agent runs in Silt
Silt drives the agent's own CLI, signed in as you are, and adds what the agent lacks. Each row works for every agent it runs, as far as that agent allows.

| | An agent on its own | In Silt |
|---|---|---|
| **Its context fills up** | Earlier work shrinks to a summary | It searches the whole history, word for word |
| **You change machine** | You commit half-done work and explain it again | Files, conversation and session arrive together, uncommitted edits too |
| **You want a second opinion** | You paste the diff into another tool | It asks an agent on another model and gets the report back |
| **A teammate takes over** | They get a branch and have to guess why | They fork the thread, read why, and send a merge request |
| **It runs a command** | You approve each one, or let them all through | A judge checks each command and says why it refused |
| **It needs a credential** | It can read yours | In the sandbox it holds a placeholder, and Silt adds the real one on the way out |

## A thread goes where the work goes
Stop on your laptop and carry on at your desk. The other machine gets the files as you left them, the conversation, and the agent's own session where it can be restored. Fork from any turn to try something else, and merge the fork back with its conversation once someone approved it.

Every message, tool call and edit is kept, so you can always find which prompt changed a line. [How a hand-off works](guide/handoff.md) · [Forks and merge requests](guide/forks-and-merge-requests.md)

## Agents work without your keys
In Silt's sandbox an agent sees its checkout and the tools it builds with. Your SSH keys, cloud credentials and other projects aren't there to find, and neither is a way into production.

You set the rules per workspace, so work and personal projects stay apart, and an org can set them for its members. The sandbox runs on Linux and WSL today; the macOS one is written but untried. [What the sandbox protects, and what it doesn't](guide/sandbox.md)

## Every agent gets the same abilities
What Silt adds goes to all of them, not to one vendor's.

- **Ask another agent.** Have Codex review what Claude Code wrote, or hand the tests to a cheaper model. [Asking agents](guide/asking-agents.md)
- **Auto for everyone.** Agents with no auto mode of their own get a judge that reads each command first. [Auto](guide/auto.md)
- **Deep research.** Several agents investigate a question in parallel and write one report with checked citations. [Deep research](guide/deep-research.md)
- **Artifacts.** Pages, sheets, decks and whiteboards that open beside the conversation, and that you edit together. [Artifacts](guide/artifacts.md)
- **Computer use.** A virtual desktop per thread, so an agent can open what it built. Linux for now. [Computer use](guide/computer-use.md)
- **Skills and rules.** Your repository's instructions reach agents that don't read them by themselves. [Your agents](guide/agents.md)
- **Local models.** Run Silt's own agent or Claude Code on a model this machine runs. [Local models](guide/local-models.md)
- **One count of cost.** Tokens and estimated spend across every agent, project and model. [Usage and cost](guide/usage.md)

## Your data stays on your machines
Silt sends no telemetry, and there is no Silt service to send any to. Threads go to the servers you run and nowhere else. Turn on Offline, and Silt connects only to those.

What leaves is what your agent sends its model provider. With a local model, nothing does. [Data protection](guide/data-protection.md) · [Every connection Silt makes](guide/network.md)

## Bring your team, on your server
The server is the same binary as the app's daemon. It gives a team forks of each other's threads with review, sign-in through GitHub or OIDC, one policy for every member's agents, and a hosted app that answers agents from a phone.

```sh
silt server init --data /var/lib/silt --public-url https://silt.example.com
silt server run --data /var/lib/silt
```

[Host a server](self-hosting.md) takes about ten minutes.

## Stay in the terminal if you like
Put `silt` in front of the CLI you already run. It records into the same threads, and `silt tui` shows them there.

```sh
silt claude
silt log
silt resume <thread>
```

[The terminal UI](guide/tui.md)

## Where Silt is today
Silt is in alpha. There are nightly builds and no stable release yet, and the sync protocol still changes, so machines and server update together. Linux and WSL 2 are the most tested. Windows and macOS build every night and have had less use on real machines; nothing is signed yet, so both warn the first time.
