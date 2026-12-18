# Every coding agent, under your control

Silt runs the coding agents you already use, and models on your own machine, from one desktop app. Each gets the same controls and more abilities than it has alone, works in a sandbox under your rules, and keeps its work on machines you own. It's open source, and you host it yourself.

[Get started](guide/index.md) · [Host a server](self-hosting.md) · [Source](https://github.com/Urcra/silt)

## Any agent, one place
Claude Code, Codex, Qudiks, Gemini CLI, Antigravity CLI, OpenCode, GitHub Copilot CLI, any agent that speaks ACP, or Silt's own agent on a local model. Pick one under the prompt box, with its model and how hard it thinks. The composer, the permission presets, steering mid-turn, the review and the history are the same for each, and a thread can move to another agent with its conversation. [Your agents](guide/agents.md).

## More from every agent
What Silt adds is offered to every agent, not one vendor's:
- history across compaction, searchable by the agent itself;
- your repository's skills and rules, for agents that don't read them;
- **Auto** for agents without an auto mode, where a judge checks each command;
- other agents to ask: a review on another model, or the tests from another harness;
- deep research, artifacts, and computer use in each model's own format;
- usage and estimated cost across all of them.

## Sandboxed, under your rules
In Silt's sandbox an agent works in its checkout with your toolchains, without your SSH keys, cloud credentials, other projects or a way into production. Credentials it needs are added on the way out, so it never holds them. Workspaces keep work and personal projects apart, each with the agents it allows and how much they may do without asking, and an org can set those rules for its members. [Silt's sandbox](guide/sandbox.md).

## Your data stays yours
Silt sends no telemetry, now or in the future, and has no service of its own to send anything to. Your threads go to the servers you run and nowhere else. Turn on Offline and Silt connects only to those servers. What leaves is what your agent sends its own model provider, and with a local model, the conversation stays on your machine. [Data protection](guide/data-protection.md) · [What Silt sends over the network](guide/network.md).

## Stop on your laptop, continue at your desk
Pick a thread up on any of your machines with the same files, the same conversation, and the agent's own session, so it remembers what it was doing. There's no work-in-progress commit to make first. Your phone follows along through the hosted app, and answers your agents' questions. [How a hand-off works](guide/handoff.md).

## Fork it, then merge it back
Try something else from any turn, with the code and conversation as they were then. Fork a teammate's half-finished work, carry it on in your own agent, and offer it back as a merge request for them to approve. Every message, tool call and edit is kept, before and after the agent compacts its context, so you can always find which turn changed a file.

## In your terminal too
Prefer the terminal? `silt claude`, `silt codex` and the others run your agent CLI through Silt with the same threads and history, and `silt tui` shows your threads and chats there.

```sh
silt claude                 # on the laptop
silt resume <thread>        # at the desk
```

## For a team, on your own server
One binary runs both the sync server and your machine's daemon. A team gets:
- one org per server, with sign-in through GitHub or OIDC and a policy for every member's agents;
- forks of each other's work, with merge requests and review;
- a hosted app for browsers and phones;
- work for several groups from one machine, or a project kept off every server. [Several servers](guide/servers.md).

Silt is licensed under the AGPL-3.0.
