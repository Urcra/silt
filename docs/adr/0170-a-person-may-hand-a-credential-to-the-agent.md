# 0170: A person may hand a credential to the agent

- Status: accepted
- Date: 2026-12-10
- Amends: [ADR 0093](0093-silt-sandboxes-the-agents-it-starts.md) (the sandbox holds placeholders), [ADR 0104](0104-one-plugin-model.md) (secrets never go to a sandbox)
- Builds on: [ADR 0065](0065-workspaces.md) (workspaces and their rules), [ADR 0106](0106-silt-s-sandbox-guards-against-an-eager-agent.md) (what the sandbox is for)

## Context
Silt's sandbox holds no credentials. The gateway adds a workspace's credentials to HTTP(S) on the way out, so the agent holds only a placeholder (ADR 0093). Secrets live in the keyring and never reach a sandbox (ADR 0104). `~/.ssh` and `~/.config` are hidden, and `--paths` refuses them as folders that hold credentials.

Some credentials aren't a person's own, and some protocols can't go through an HTTP gateway. A hardware lab run with labgrid is both:
- a coordinator speaks gRPC to its clients, with no authentication;
- exporters are reached over SSH on their own port, and the devices under test through the exporter, with `labgrid-bound-connect` as the `ProxyCommand`;
- every member of the team uses one shared lab key, which already ships to everyone inside the labgrid client's container image.

The team wants agents in Silt's sandbox to run `labgrid-client` and the lab's pytest suites themselves. For that, the agent needs SSH to the lab and the lab key. It must still never get the person's own keys, ssh-agent, cloud tokens or browser sessions. The gateway can't add a key to SSH, and a plugin would have to model every command a test suite runs.

## Decision
**A person may hand a credential to the agent.** This is an exception to ADR 0093 and 0104, not a reversal of them. By default, still no secret reaches a sandbox. A handed credential is one or more files, such as an SSH key and the `ssh_config` naming its port, given to one workspace:
```bash
silt credential hand lab-ssh --workspace cc --file '~/.ssh/id_ed25519=./lab-key' --file '~/.ssh/config=./lab-ssh-config'
```
- **The agent holds it.** It's marked so everywhere: `silt credential list`, `silt access doctor`, the daemon's `/api/credentials` and the thread's Access (`AccessView.handed`). Handing one warns that the workspace's sandboxed agents can read it, use it, and send it anywhere their network reaches.
- **Kept on this machine.** Each file's content goes to the keyring (`--file`) or is printed by a command run outside the sandbox as each run starts (`--command`). `handed.json` in Silt's data keeps only the names, workspaces, paths and sources. The secret is never synced, never in a policy and never in the checkout or the home folder.
- **Each run gets its own copy.** As a run starts, Silt writes its copies for this user alone (0600) in the runtime folder (`$XDG_RUNTIME_DIR`), outside every path the sandbox mounts. It mounts each one read-only at its path, and removes them when the run ends. A credential goes in whole or not at all.
- **Only where the sandbox has ground of its own.** A path must be a plain full path (`~/` is the home folder) and not under `/proc`, `/sys` or `/dev`. It must land where nothing of the machine's is mounted, or on what the sandbox hides or holds as its own. So `~/.ssh/id_ed25519` goes over the hidden `~/.ssh`, and the rest of `~/.ssh` stays hidden. A path inside a folder handed in from the machine, such as the checkout or a cache, is refused, as a mount point there would leave a file in the real folder.
- **Every agent the same way.** It's a mount in the sandbox plan, so every agent CLI Silt sandboxes gets it, and so do the judges and ACP agents Silt starts. A plugin's MCP server never gets one.
- **Rules.** `refuse` takes `handed`: a workspace or org that refuses it gets no handed credential, and the refusal is said when a run starts. A policy may also expect one by name, with what it is and where to get it (`expect_handed`, `--expect-handed lab-ssh="the lab key from the labgrid image"`). A run where an expected credential is missing says so, and says how to add it. Policies combine as before: both lists apply, the org's description holds, and a refusal wins over an expectation.
- **The network still bounds it.** Handing a credential opens nothing. The lab is reached only where the workspace's rules already reach it, such as `--ranges 10.110.20.0/24`.

## Consequences
- An agent can take a handed key anywhere its network reaches, and keep a copy in the checkout. Hand over only what's shared and can be rotated, never your own keys. The rest of `~/.ssh`, ssh-agent and the keyring stay out.
- macOS's Seatbelt can't show a file under another name, so a handed credential isn't mounted there; runs say so, and it waits for the container and VM backends.
- A policy's `expect_handed` is new: an older server drops it, so the server is updated before an org relies on it. It's additive, so `PROTOCOL` stays.
- An org can't open a range from `silt org policy` yet; each member's workspace names the lab's range with `--ranges`.
- The web UI's Settings and thread Access show handed credentials once their screens are agreed; until then, the CLI and API do.
