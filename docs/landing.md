# Run coding agents without handing over your keys.

Silt is an open-source desktop app for Claude Code, Codex and the other agents you use. Its sandbox keeps your credentials, your other projects and production out of an agent's reach. Silt itself sends no telemetry, and has no service to send it to.

[Download the nightly](https://github.com/Urcra/silt/releases/tag/nightly) · [Read the guide](guide/index.md)

## How the sandbox works
Turn it on for a workspace or a single thread. The agent starts from an empty root on your own machine, and Silt puts in only what the work needs. You choose its network too: none, any public host, or only through Silt's gateway, as drawn here. Pick something an agent might do, and follow it.

## No telemetry, now or later
Silt collects no usage data and no crash reports. There is no account to make and no Silt service in between, so your threads stay on your machines and on servers you run.

Silt makes a few connections of its own, each with a switch. **Offline** turns them all off at once, and leaves only your own servers. Your agents still talk to their model providers, unless you run a model on this machine. [Every connection Silt makes](guide/network.md) · [Data protection](guide/data-protection.md)

## What changes when an agent runs in Silt
Silt drives the agent's own CLI, signed in as you set it up, and puts limits around it that hold whichever agent you pick.

| | Most agents on their own | In Silt |
|---|---|---|
| **It goes looking for a password** | It can often read what you can | With the sandbox on, your credentials aren't there to find |
| **It tries to reach production** | It can often use your network and VPN | Your VPN and private networks are out of reach, and you can list the only hosts it may use |
| **It runs a risky command** | It asks you, unless it has an auto mode | On Auto, a judge reads each command first, for agents with no such mode |
| **It works on code under an agreement** | You remember which agent may see it | The workspace allows only the agents you chose |
| **Its context fills up** | Earlier work shrinks to a summary | It searches the whole history, word for word |

## Different rules for different work
Each project follows its workspace's rules, so your side project can run loose while your employer's code doesn't.

- **Pick the agents.** A workspace lists which agents may run in it, and the most each may do without asking. [Workspaces](guide/workspaces.md)
- **Have commands checked.** On Auto, a judge lets safe commands through, refuses the rest and says why. You can overrule it. [Auto](guide/auto.md)
- **Give access when it's asked for.** An agent that needs a folder or a local port asks for that one, and you decide. [Folders and ports](guide/sandbox.md)
- **Keep it on this machine.** A Local only workspace runs local models and syncs nowhere. [Local models](guide/local-models.md)
- **Strip secrets before they sync.** Keys and tokens in a conversation are replaced before it leaves your machine for your server. [Secrets](guide/agents.md)
- **Set it for everyone.** An org's rules apply to every member's agents, and members can only tighten them. [Self-hosting](self-hosting.md)

## Abilities for every agent
What Silt adds is offered to all of them, and each takes it as far as it can. [Where they differ](guide/agents.md)

- **Whole history.** Every message, tool call and edit is kept and searchable, before and after compaction. [History](guide/history-and-search.md)
- **Another agent's opinion.** Your agent can ask one on a different model to review its work. [Asking agents](guide/asking-agents.md)
- **Deep research.** Several agents read the web from inside the sandbox and write one report with checked citations. [Deep research](guide/deep-research.md)
- **Computer use.** Once a workspace allows it, a thread gets a virtual desktop to try what it built. Linux for now. [Computer use](guide/computer-use.md)
- **Local models.** Run Silt's own agent, or Claude Code, on a model this machine runs. [Local models](guide/local-models.md)
- **Artifacts.** Pages, sheets, decks and whiteboards that open beside the conversation. [Artifacts](guide/artifacts.md)
- **One count of cost.** Tokens and estimated spend across every agent, project and model. [Usage and cost](guide/usage.md)
- **Pick up elsewhere.** Through a server you run, a thread moves to your other machines with its uncommitted files. [Hand-off](guide/handoff.md)

## Run your own server, or none
Silt works on one machine with no server at all. To carry threads between machines, or to share rules and work with a team, host one yourself. It is the same binary.

```sh
silt server init --data /var/lib/silt --public-url https://silt.example.com --take-threads
silt server run --data /var/lib/silt
```

[Host a server](self-hosting.md) takes about ten minutes.

## Stay in the terminal if you like
Put `silt` in front of the CLI you already run. It records into the same threads, and `silt tui` shows them there.

```sh
silt claude
silt log
silt tui
```

[The terminal UI](guide/tui.md)

## Where the sandbox stops
It is built for an agent that is eager, not one that is hostile. Code it wrote can do anything once you run it outside the sandbox, so review it first. What the agent reads still goes to its model provider. If you use a Claude subscription rather than an API key, its sign-in is kept inside the sandbox, where commands the agent runs can read it.

It runs on Linux and WSL 2 today. The macOS one is written but untried, and native Windows has none yet. [What it protects, and what it doesn't](guide/sandbox.md)

## Where Silt is today
Silt is in alpha. There are nightly builds and no stable release yet, and the sync protocol still changes, so machines and server update together. Linux and WSL 2 are the most tested. Windows and macOS build every night and have had less use on real machines; nothing is signed yet, so both warn the first time.
