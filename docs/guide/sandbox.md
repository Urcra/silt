# Silt's sandbox: what it protects, and what it doesn't

Silt's sandbox runs an agent, with everything it starts, in a world of its own on your machine. It sees the thread's checkout and the tools it builds with, and little else. A workspace turns it on with `silt workspace policy Work --silt-sandbox on`, a single thread with the shield before the agent's mark in its composer, and [Workspaces](workspaces.md#silt-s-sandbox) says what each of its rules hands over. This page says what it's for, how it works, and where it stops.

## What it's for
The sandbox is meant for an agent that is eager rather than hostile. An agent can try very hard to get its task done. It's debugging a bug that only shows in production, so it goes looking for the production database's password in your shell's variables, your `~/.aws`, your `~/.pgpass` or your SSH keys. Or it decides the fix needs a change on a server it can reach over your VPN, or it pushes a branch with your forge token. None of this is malice, and an agent asked to "find out why it fails" may still do it.

In the sandbox, that agent finds nothing to do it with:
- **No credentials.** Your SSH, cloud and forge credentials, keyrings and password managers aren't there, and neither is the agent's own stored sign-in. Of your shell's variables, only an allowlist goes in, and never one named as a token, key, secret or password. A credential the workspace gives it is added by Silt's gateway on the way out, only to the host it's for, so the agent holds only a placeholder. The one exception is a credential you hand the agent yourself, such as a lab's shared SSH key (below).
- **No way in to production.** Full internet never reaches this machine, its networks, your VPN's private ranges or cloud metadata. Production is reached only through [plugins](plugins.md), which Silt runs outside the sandbox. A change there waits for you to approve Silt's own copy of the request, and data rules can keep a class of data, such as location data, from the agent entirely.
- **No acting as you.** It can't reach your `ssh-agent`, Docker, D-Bus or Silt's own socket. Its channel to Silt answers only for its own run, and can't approve anything.
- **Nothing that runs later by itself.** It can't change what git, Silt or the agent itself would run outside the sandbox without your asking: the checkout's `.git` and its `config`, `hooks` and `commondir`, `.silt`, and the agent's settings, memory, plugins, hooks, MCP servers, commands and skills.
- **Only its own project.** It sees its project's sessions, not other projects', and none of Silt's data.

## What it isn't for
The sandbox is not a wall against an adversary who controls the agent, such as a prompt injection that tells it to attack you. It can't be, because the agent's work is code you will run.

An attacker who can make the agent write anything can write a test. When you then run `npm test` or `cargo test` on your machine, outside the sandbox, the test runs as you, with everything the sandbox kept from it. The same goes for a build script, a `Makefile`, a dependency the agent added, a `.envrc`, an editor's task file, or a git hook a tool installs from the repository. Nothing the sandbox does can tell good code from bad code that you later choose to run.

So the sandbox keeps the agent's reach small while it works, and you decide what it made is safe:
- **Review the agent's changes before you trust them.** Read the diff of everything it changed in the folders it could write (below) before you run its tests, build it, or merge it, as you would a colleague's pull request. Silt's thread shows every file it edited, and `silt diff` shows what changed.
- **Run untrusted work in the sandbox too.** Tests and builds the agent runs itself stay inside. A command you run from your own shell doesn't.
- **Expect what it can read to be sent out.** With full internet, an agent can send what it sees, the code and what you showed it, anywhere public. Choose `--network gateway` with a list of hosts, or `none`, where that matters.

## What it can change
These are the folders whose changes outlive the run, and so the ones to review:
- **The thread's checkout**, all of it but what's pinned above. This is the work.
- **The git dir's objects, refs and index**, so it can commit. Branches and commits it made show in `git log`.
- **Build caches** shared with your own builds: `~/.cache`, `~/.npm`, `~/.cargo/registry` and `~/.cargo/git`, `~/go/pkg`, pnpm's store and Gradle's caches. They're writable so builds are fast; a build you run later reads them, so clear them if a run went somewhere you didn't expect.
- **The agent's own folder**, such as `~/.claude`, for its sessions in this project.
- **What plugins give it:** a folder Folders granted writable, and the work area at `/silt/work` where it clones what GitHub's plugin keeps for the thread ([Plugins](plugins.md)).
- **What the workspace hands over writable**, with `--paths /path:rw`, `--docker on` or `--ssh-agent on`. Docker is root on your machine, and the SSH agent signs as you, so a workspace that hands those over gives up much of the above.

## Ports on this machine
An agent in the sandbox reaches no server on this machine's `localhost` but the ports its workspace hands it (`--ports`). When it needs one, such as the app's database, or the test and dev servers it starts itself, it asks with Ports' tool, `ports_request`, as it asks for a folder:
- **One port:** a card names `localhost:<port>` and the agent's reason. Whatever listens there answers the agent, with what it lets anyone on this machine do: a database that trusts local connections gives it all its data.
- **Local servers:** every port but those listening when the agent starts, well-known services' (databases, queues, search, local models, container engines) and Silt's own. It's for tests and dev servers, including those on random ports. A service you start after the agent did is reachable to it, unless it's a well-known one.
- **The workspace's rules answer first:** `silt workspace policy <workspace> --ask-ports 5432:ask,6379:never,local-servers:ask`. A port no rule names is asked, and an org's rules only tighten yours. Silt never hands over the port its own web UI listens on.
- **Then it's restarted with it**, when its turn ends, and its session goes on. The restart stops what it had started, so it should ask before starting the servers it will connect to.

On Linux the agent has a `localhost` of its own, so the servers it starts already answer it and local servers change nothing; a granted port is relayed into its network. On macOS the sandbox shares this machine's `localhost`, so it lets the agent connect only to the ports granted, or to local servers.

## Starting on a Mac
In the desktop app, open **Settings → Workspaces**, choose the workspace, and check **Run its agents in Silt's sandbox**. Confirm **Seatbelt** is selected and save the workspace. Start a new thread in a test project. Ask the agent to edit a file and stage it, then stop and restart the agent and check the thread's access settings. Use **No network** for a local agent that doesn't need a connection. For a hosted model, allow its provider through the gateway.

`silt access doctor` checks that macOS can apply a Seatbelt profile. It doesn't check an agent's sign-in or its connection to the model. Claude Code signs in separately inside the sandbox (below). Its personal prompt history is hidden and its personal `.claude.json` is read-only.

## How it works
On macOS, Silt uses Seatbelt. It can't give an agent a filesystem of its own, so it refuses everything but what the agent needs: macOS itself, Apple's developer tools, the toolchains in `/opt`, `/usr/local` and your home folder, frameworks in `/Library`, and the folders listed above. Other volumes, `/Users/Shared`, other projects and the rest of your home folder stay unreadable, so a folder outside your home is out of reach until the agent asks for it and gets it. On Linux, Silt builds the sandbox with bubblewrap, from your distribution's `bubblewrap` package, with these additional protections:
- **A root of its own.** The sandbox starts from an empty root and Silt mounts in what it needs: the system's folders and your toolchains read-only, then the checkout, the git dir and the agent's folder writable, then what must stay read-only on top of those. What isn't mounted can't be found, under any name: a link that leads to your home folder, Silt's data or a credential isn't followed into it.
- **Its own processes and network.** It has its own process, user, IPC and host-name namespaces, so it sees and signals only its own processes, and stopping the run ends all of them. Its network is its own too: none at all, a relay to Silt's gateway only, or full internet through pasta, with routes it can't change that make this machine, its networks and cloud metadata unreachable.
- **A filter on system calls.** It can't type into your terminal, use `io_uring`, open the kernel's keyrings, or reach a virtual machine's host over vsock.
- **The gateway.** Its HTTP(S) leaves through Silt's gateway, which refuses hosts the rules don't allow and addresses on this machine and its networks, however they're written, and adds the workspace's credentials for the hosts they're for. The sandbox trusts the gateway's own certificate authority, whose key stays outside.
- **One channel to Silt.** Its hooks and Silt's tools reach the daemon through a socket that answers only requests carrying the run's token, and only for its own thread.

## Tailscale and VPNs
Tailscale's ranges (`100.64.0.0/10` and `fd7a:115c:a1e0::/48`, inside `fc00::/7`) are blocked by default alongside your local networks, so an eager agent cannot reach tailnet hosts without permission.

- **Keep production behind a plugin.** For production hosts on your tailnet, leave the ranges blocked and expose only the specific operations the agent needs through a [plugin](plugins.md) (such as `silt.ssh-commands` or `silt.graphql`), which runs outside the sandbox with approvals.
- **Open one Tailscale host.** To let a sandbox reach a single dev or lab peer, allow its IP alone: `silt workspace policy Work --ranges 100.101.102.103`. That opens `/32` only and keeps the rest of the tailnet—including Tailscale's local `100.100.100.100` service—blocked.
- **Open the whole tailnet.** `silt workspace policy Work --ranges tailscale` expands to `100.64.0.0/10` and `fd7a:115c:a1e0::/48` while keeping LAN (`10.0.0.0/8`, `172.16.0.0/12`, `192.168.0.0/16`), loopback and cloud metadata blocked. Note that `100.64.0.0/10` includes Tailscale's `100.100.100.100` address.
- **MagicDNS names.** In `--network full`, `pasta` forwards DNS queries to the host's resolver, so full Tailscale names (`host.tailnet.ts.net`) resolve inside the sandbox. Short MagicDNS hostnames without the `.ts.net` suffix do not resolve because the sandbox uses a minimal `/etc/resolv.conf` without search domains.

## Where it stops
- **Host network** (`--network host`) gives the sandbox this machine's own network, `127.0.0.1` and Silt's web UI included. It's for when nothing else works.
- **On macOS**, Seatbelt has no process namespace, so a process that detaches can outlive its run, and full internet goes through the gateway only.
  - **Temporary files** go in `$TMPDIR`, which Silt points at the run's own folder. `/tmp` is shared by everything on the Mac, so a tool that writes to `/tmp` itself is refused there.
  - **Build caches** in `~/Library/Caches` are writable for the tools that keep them there, such as Go, pip, Poetry, pnpm, Yarn, Playwright, Deno, node-gyp, CocoaPods and SwiftPM. Other apps' caches there stay out of reach.
- **The agent's own model** is reached, so what the agent reads goes to its provider, as it would without the sandbox.
- **A sign-in kept in the agent's folder** isn't shown in the sandbox. A sandboxed agent signs in for itself or uses a key the gateway adds.
  - **GitHub Copilot on macOS**: start a sandboxed thread with gateway or full internet access. Without a configured `COPILOT_GITHUB_TOKEN`, choose a sign-in on the Mac running Silt. **Use saved sign-in** asks Keychain for Copilot's last GitHub account. **Sign in with GitHub** shows a device code to enter on GitHub. It runs Copilot's login on the Mac, can update its shared sign-in and may still require Keychain access. If macOS asks for a password you don't know, cancel the prompt and choose **Use a session token**. Paste a fine-grained GitHub personal access token with **Copilot Requests** permission in that field, never in chat. The gateway holds the token in memory; the agent gets a placeholder. Stop the agent to disconnect. This doesn't revoke the token on GitHub or sign the Mac out of Copilot.
  - **Claude Code** gets a config folder of its own in the sandbox (`sandbox-sign-ins/claude-code` in Silt's data folder), linked to your own Claude folder for everything but the sign-in. Choosing *Claude Subscription* on the card in its thread signs it in there, through Claude Code's own sign-in page, and every sandboxed Claude run after uses it. `/login` in a sandboxed `silt claude` does the same. Your own Claude Code's sign-in isn't touched. Claude is told not to read the sandbox's sign-in, but commands it runs there can, so it can send it anywhere the run's network reaches.
  - **An API key** in the workspace's environment (`ANTHROPIC_API_KEY`) keeps the sign-in out of the sandbox: the gateway adds the key, and the agent holds only a placeholder. It's used whenever there is one.
- **A credential handed to the agent** (`silt credential hand`) is in the sandbox, read-only at its path, for the run: the agent holds it and can send it anywhere its network reaches. Hand over only what's meant to be shared, such as a lab's key, never your own; the rest of `~/.ssh` stays hidden. On macOS it isn't handed yet. [Workspaces](workspaces.md#credentials-handed-to-the-agent) says how.
