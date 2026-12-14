# Record cloud sessions

> **Experimental.** This works, but its design is still a proposal ([ADR 0038](../adr/0038-cloud-sessions.md)), and it depends on how Claude Code on the web starts sessions, which can change.

Claude Code on the web runs each session in a container that is thrown away afterwards. Silt can record those sessions as threads and push them to your server, so that you can search them, resume them on your own machine, or fork them. See [ADR 0038](../adr/0038-cloud-sessions.md) for why it works this way.

There, Claude Code starts itself, so `silt claude` can't start it. Instead, hooks in the repository start the recording.

## Set it up
1. **Allow the server.** In the cloud environment's settings, allow your Silt server's host in the network policy.
2. **Give the environment an account.** Add these as environment variables:
   - `SILT_SERVER`: your server's URL;
   - `SILT_USER`: your account on it;
   - `SILT_PASSWORD`: its password.

   Use your own account: a thread belongs to the account that recorded it, and only its owner resumes it rather than forking it. Anyone who can edit the environment can read the password, and `silt server user sign-out <you>` signs every container out, along with your other devices.
3. **Install and sign in.** Make the environment's setup script run [`packaging/claude-cloud/setup.sh`](https://github.com/Urcra/silt/blob/main/packaging/claude-cloud/setup.sh), or the same steps:
   - install `silt`;
   - run `silt auth login --server "$SILT_SERVER" --user "$SILT_USER" --password-stdin`, with the password on stdin.
4. **Add the hooks.** Copy [`packaging/claude-cloud/settings.json`](https://github.com/Urcra/silt/blob/main/packaging/claude-cloud/settings.json) to `.claude/settings.json` in your repository, or merge its `hooks` into the one you have.
   - Each hook does nothing unless `CLAUDE_CODE_REMOTE` is `true` and `silt` is installed. So on your own machine, where `silt claude` adds its own hooks, the session isn't recorded twice.
   - `SessionStart` runs `silt track --from-hook`, which starts recording the session the hook names.
   - The other hooks are the ones `silt claude` adds.

Start a cloud session in that repository. Its first hook starts the recording, and every `Stop` pushes the thread to the server. Then, on your machine, `silt log` or `silt search` finds it, and `silt resume <thread>` continues it there.

## Start and steer them from the web UI
On a machine where `claude` is signed in to your claude.ai account, Silt's web UI starts cloud sessions and talks to them, without a terminal ([ADR 0040](../adr/0040-cloud-sessions-from-the-web-ui.md)). It runs your own `claude`, so your sign-in never leaves it.
- **Start one.** On a new thread, pick **Cloud** under the composer, describe the task, and start it. Silt runs `claude --cloud` in the project's clone, which starts the session from the clone's GitHub remote at its current branch, so push the branch first. The session is listed under **Cloud sessions**, with a link to claude.ai, until its thread arrives. A repository set up as above records it; elsewhere, only the link is shown.
- **Send it a follow-up.** A cloud thread says so at its top, links to claude.ai, and has a box for a follow-up. Silt passes it on with `claude -p --cloud`, and the reply arrives as the thread's next turn.
- **Bring it here.** **Resume** brings the thread's code and conversation to this machine, like any thread. From then on it follows the session here rather than the cloud one, so its follow-up box goes away.

The server's hosted app shows cloud threads and their links, but can't start or steer them: only a machine with `claude` signed in can.

## Codex Cloud threads
On a machine with `codex` 0.174 or later, signed in with ChatGPT, the web UI also starts and steers Codex Cloud threads ([ADR 0218](../adr/0218-codex-cloud-threads-from-the-web-ui.md)). It runs your own `codex`, and never reads its sign-in.
- **Start one.** On a new thread, pick **Cloud**, then **Codex**, and describe the task. Silt runs `codex exec --cloud --json` in the project's clone. Without an environment, Codex starts from the clone's GitHub `origin`, so the clone needs one; to use one of your saved Codex Cloud environments instead, give its id under **environment**.
- **Watch it.** The thread opens as soon as Codex names it, and records what Codex prints as it works. Unlike a Claude Code cloud session, it needs no setup in the repository.
- **Send it a follow-up.** The thread's composer sends `codex exec --cloud resume`, recorded as the next turn. It waits while a turn is running, and the thread keeps its model and environment. Only the machine that started the thread sends follow-ups, as only it records the thread.
- **Bring the work here.** Codex Cloud doesn't send back a diff. The agent pushes a branch, so fetch that branch to work on its changes. The thread's own files stay where it started.

When a thread stops to wait for approval or input, its turn ends with a note saying so. Continue it in an interactive client with `codex resume --cloud <id>`; Silt never answers for you. A usage limit or any other failure ends the turn with Codex's message, and Silt doesn't retry.

## Let agents start and steer them
An agent Silt runs can hand a whole task in its project to a cloud session, as it would ask another agent ([Agents asking other agents](asking-agents.md), [ADR 0217](../adr/0217-agents-start-and-steer-cloud-sessions.md)). The daemon runs your own `claude`, as **In the cloud** does, so this needs a machine where `claude` is signed in, and your sign-in never leaves it.
- `silt_cloud` starts a session for the agent's project, from its GitHub remote at its current branch, with only the task it gives. It answers with the call's id and the session's link.
- `silt_cloud_send` sends a session it started a follow-up, through `claude -p --cloud`, as you would.
- `silt_cloud_wait` waits for what comes next: your answer, the start, or the session's next turn ending, whose last message it returns. Turns come back only from a repository set up as above.

Each waits up to 50 seconds. What comes later, your answer or the start's outcome, reaches the agent by itself, as an ask's report does.

**You allow each call.** Whatever the thread's permissions, a card in the thread asks you, naming the agent, the cloud and its vendor, the repository and branch, that it spends your plan, and the whole task or follow-up. **Allow once** starts it; **Refuse** tells the agent no, with your words if you give any. Only this machine's web UI answers it, on the machine or a phone paired with it. For an agent Silt runs, this card replaces the agent's own permission request for the tool, except on Plan. In the thread, each call shows as a card with its state, who let it through, the session's link and thread, and its last turn.

**Rules,** in Settings › Workspaces, beside the ask rules. An org's policy can turn calls off, narrow them and lower the caps, but never opts you into the three marked *yours only*.

| Rule | By default |
|---|---|
| Agents starting cloud sessions: Never or Allowed | Allowed, each call asking you |
| Clouds they may start | Any: Claude Code on the web, for now. Antigravity's Remote Agents aren't one yet: starting one needs a terminal, and agy may stop to ask you something Silt never answers for you |
| Without asking you (*yours only*) | No |
| Agents of another vendor than the cloud's (*yours only*) | No: only Anthropic's agents start Claude Code sessions |
| Asked agents may start them (*yours only*) | No |
| Running at once, per thread | 2 |
| Calls an hour, starts and follow-ups, on this machine | 10 |

A call the rules refuse fails at once, with the reason, and nothing is started or asked. When `claude` says your plan's usage limit is reached, the call fails, and Silt refuses every call to that cloud for an hour, by any agent, rather than retrying. Each call is kept in `cloud_calls.json` in Silt's data folder, with the agent that made it and who let it through.

## Start Antigravity Remote Agents from the web UI
> **Experimental, and untried on a real account.** Silt follows Antigravity's documented flags, but nobody has yet run it against an account with Remote Agents (#888). The parts marked *unverified* below are what that run would settle.

Antigravity's Remote Agents run `agy` conversations in Google's cloud. They need Antigravity CLI 1.4.12 or later, and a personal Google AI Pro or Ultra account; Google is rolling them out gradually. Silt runs your own `agy`, signed in as you signed it in, and never reads its sign-in ([ADR 0216](../adr/0216-antigravity-remote-agents-started-through-agy.md)).
- **Start one.** On a new thread, pick **Cloud**, then **on Antigravity**. Pick its remote project:
  - **this machine's project**, the `CLI Project (<hostname>)` agy makes on its first remote run;
  - **a new project**, named after the folder;
  - a project you name, by its name or id.

  Describe the task and start it. Silt runs `agy --remote-agent --prompt-interactive=<task>` in the project's clone, in a terminal of its own, for up to a minute and a half.
- **How Silt knows the conversation.** For that run alone, Silt gives agy a `statusLine` command through `--settings`, and agy hands it the conversation's id. Your own `settings.json` isn't touched, and nothing is read off agy's screen except the last lines shown when a start fails. Whether agy runs the status line in a remote session is *unverified*.
- **Once the conversation is named,** Silt ends its `agy`, and the conversation runs on in the cloud. Antigravity documents that remote agents keep working without your device, but that they outlive the `agy` that started them is *unverified*.
- **Continue it in your terminal.** The launch is listed under **Cloud sessions** with `agy --remote-agent --conversation=<id>` and a button to copy it. Run that, or open the conversation in the Antigravity app or on the web.
- **Silt never answers agy's prompts.** It never types into agy's terminal. If agy was asking you to allow a tool when Silt let go, the launch says so: continue in your terminal to answer it.
- **It isn't recorded.** Antigravity keeps a remote conversation's transcript in its cloud, with no way for Silt to read it yet, so the launch doesn't become a thread.

If agy exits, reports an error or names no conversation in time, the start fails with agy's last lines. That happens to an account without Remote Agents, and to an `agy` older than 1.4.12.

Only the machine where you click **Start** runs it, with your own sign-in. The hosted app can't start one, and nor can anyone else on a shared server.

## Limits
- **Unpushed work is lost with the container.** A thread is pushed when each turn stops, and by the daemon while the session runs. Whatever the container still held when it was reclaimed is gone, but so is the session itself.
- **A resumed cloud session becomes a new thread.** A container that starts again for the same session begins with an empty store, so Silt doesn't know the session's thread and records it from the start as another one.
- **Resuming into a cloud session isn't possible.** Claude Code chooses the session there, so `silt resume` can't hand it a recorded one. Threads go from the cloud to your machines, not back.
- **A Codex Cloud thread records only the turns Silt sends.** Turns sent from ChatGPT or Slack, and what the agent does after an approval given elsewhere, aren't in it.
- **Starting reads what `claude --cloud` shows.** It only runs in a terminal, so Silt gives it one and waits up to a minute for it to name the session. If a Claude Code release changes what it shows, starting fails with the terminal's last lines as the error.
- **The setup script builds `silt` from source,** without the web UI, which takes a few minutes in each new container. The environment's network policy must allow `github.com`, and crates.io's hosts unless the package registries are allowed.
