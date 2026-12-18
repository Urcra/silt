# Data protection

Silt is software you run, not a service. Whoever runs it, you on your own machines or your organisation on its server, decides where agents' work goes and answers for it, as the controller of that data. This page says what Silt lets you decide and what it does by itself, so you can check it against your own obligations, such as the GDPR's. It is not legal advice, and Silt doesn't make anyone compliant by itself.

## What Silt holds
A thread holds what an agent did: your prompts, the agent's replies and thinking, its tool calls and what they printed, the files it changed, and comments, merge requests and artifacts. That can include personal data whenever the code, the logs or the conversation do. Silt also holds, per person, what they pinned, snoozed and read, their memory and design systems, and on a server their account and devices.

## Where it lives
- **On your machines.** Each machine keeps its threads in Silt's data folder (`~/.local/share/silt`, or `$SILT_HOME`).
- **On the servers you run, and nowhere else.** There is no Silt service, and Silt sends no telemetry, analytics or crash reports ([What Silt sends over the network](network.md)).
- **One server per thread.** Each thread syncs with its own server only, and never moves to another. A server is one org ([Several servers](servers.md)).
- **What reaches a server is the org's choice.** An org's admins set which of members' threads, agent status and artifacts the server takes, and the server refuses anything above that ([What reaches the server](../self-hosting.md#what-reaches-the-server)).
- **Kept on one machine.** A project can be kept off every server, and a workspace with `--home-locked on` keeps its projects on its own server only ([Workspaces](workspaces.md)).

## Who else receives it
- **Your agents' model providers.** What an agent reads goes to its provider through the agent's own CLI, as it would without Silt: Claude Code to Anthropic, Codex to OpenAI, and so on. Silt can't change what a provider does with it. A workspace's rules can allow only the agents your agreements cover (`silt workspace policy Work --agents claude`), and an org can set that for its members.
- **No one, with a local model.** In a Local only workspace, agents run on a model this machine runs and the conversation never leaves it ([Local models](local-models.md)).
- **Dictation.** Silt's own speech model runs on the machine and keeps no audio. ElevenLabs Scribe is used only if you choose it, and a workspace or org can refuse it (`--dictation local`).
- **Plugins** reach the services you set them up for, with credentials the agent never sees. Data rules can keep a class of data, such as location data, from the agent entirely ([Plugins](plugins.md)).

## Keeping less
- **Secrets** in the conversation are replaced before anything leaves the machine: variables named like keys and tokens, values in your `secrets` file, and well-known token formats ([Secrets](agents.md#secrets)). Redaction is a safety net, not a guarantee ([Security](https://github.com/Urcra/silt/blob/main/SECURITY.md)).
- **Files follow git:** what you would commit syncs, and what's ignored doesn't. Large files over the record limit are kept by path and size only ([Workspaces](workspaces.md#files-too-large-to-record)).
- **Screenshots** from computer use stay on the machine that took them unless a workspace syncs them, as Silt can't redact a screen.
- **Logs** hold paths, ids, timings and errors, not what agents said or files' contents, and keep at most 80 MB and 30 days.
- **Offline** turns off every connection Silt makes on its own, leaving only your servers.

## Who sees it
A thread is private to its owner or visible to the org, by project and by thread, and read-only links can be turned off by the org ([Sharing and who sees what](sharing.md)).

## Erasing it
- **A thread.** `silt thread delete <thread>` moves it to the trash on every device, and `silt thread purge <thread>` removes it for good: from every machine, from the server's search index and blobs, and with its git mirror once nothing of its family is left. The server purges threads left in the trash after `trash_days`, 30 by default.
- **What forks keep.** A fork keeps what it was built on, so a purge leaves the parts of the thread that other threads' forks started from.
- **An org's level.** Lowering what reaches a server moves the threads above it to the trash, and they're purged after the trash period.
- **A Local only thread** can be erased from its machine for good with its forks, its checkouts and the agents' own copies of its session: `silt thread erase <thread>` ([Local models](local-models.md#erase-a-thread)).
- **Backups and other copies.** A purge doesn't reach a server's backups, or the copies an agent's own CLI keeps of its sessions on each machine.
- **Not yet.** Only a thread's owner can purge it, and removing a member signs them out without erasing their account or threads. Erasing a person, and purging threads for them, is planned in [#980](https://github.com/Urcra/silt/issues/980).

## Taking it with you
Everything is on your machines in Silt's data folder, and each agent's own session is kept as the agent wrote it, so `silt resume` gives it back to the agent. `silt show`, `silt history` and `silt diff` print a thread, and an artifact downloads as a file. One export of everything Silt holds about a person is planned in [#981](https://github.com/Urcra/silt/issues/981).

## Keeping agents in their lane
Silt's sandbox keeps an agent away from your credentials, other projects and production while it works, and a workspace caps how much it may do without asking ([Silt's sandbox](sandbox.md), [Workspaces](workspaces.md)).
