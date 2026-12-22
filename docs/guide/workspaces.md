# Workspaces: work and personal projects apart

A workspace is a set of projects with three things of its own:
- the server its threads sync with, or none;
- what new threads start with;
- the rules for the agents started in it.

Use one for work and one for personal projects, say. Work then syncs with your company's server and uses only the agents its agreements allow, while personal projects sync with your own server, or stay on this machine. An agent in one workspace never sees the other's threads through Silt.

Until you make a second workspace, everything is in **Default**, which syncs with the first server you signed in to, as before.

## Make a workspace
```bash
silt workspace new Work --server https://silt.acme.dev --remote 'github.com/acme/*' --folder ~/work
```
- `--remote` puts in it the projects whose remote matches: `*` is one path segment, and a trailing `**` is any number of them.
- `--folder` puts in it the clones at or under a folder.
- `--server` names where its threads sync; that server's org policy applies in it, as a server is one org. `--local` keeps them on this machine.

The most specific rule decides: a remote beats a folder, and a longer match beats a shorter one. Projects nothing matches go to the default workspace; `silt workspace default <name>` changes which that is. To put one project somewhere by hand, run `silt workspace assign <workspace>` in its clone, and `silt workspace assign --rules` to give it back to the rules.

`silt workspace which` says which workspace a clone is in, and why. `silt workspace list` lists them all, with their projects. In the web UI it's Settings › Workspaces, and the top of the sidebar names the workspace shown and switches to another, or to all of them.

A project whose threads already sync with a server can only move to a workspace that syncs with the same server: threads never move between servers.

## Examples
```bash
# Work: only Claude Code, asking before commands outside the sandbox and free inside it
silt workspace new Work --server https://silt.acme.dev --remote 'github.com/acme/*'
silt workspace policy Work --agents claude --silt-sandbox on \
  --max-preset ask_before_commands --max-preset-sandboxed full_access \
  --network gateway --hosts '*.github.com,registry.npmjs.org'

# Personal: any agent, synced with your own server
silt workspace new Personal --server https://silt.example.com --folder ~/src

# Incidents: logs with personal data, local models only, never leaving the machine
silt workspace new Incidents --local-only --folder ~/incidents
```
The rest of this page says what each part does.

## Rules
```bash
silt workspace policy Work --agents copilot --max-preset ask_before_commands --sandbox on
```
- `--agents`: the agents allowed, such as `claude`, `codex`, `copilot`, `gemini`, `agy` and `opencode`, or `any`. One name covers an agent's command-line program and its web UI adapter. An agent alone allows all its accounts, and `agy:acme` only that one ([Agent accounts](#agent-accounts)). `--custom-agents off` refuses the agents in your `agents.json`.
- `--max-preset`: the most an agent may do without asking: `ask_for_everything`, `plan`, `ask_before_commands`, `auto` or `full_access`. It also caps the agent's own modes, such as Claude's auto mode and bypass permissions, and Copilot's Autopilot.
- `--max-preset-sandboxed`: the same for an agent in Silt's sandbox, or `same` for `--max-preset`'s, which holds there when it isn't set. With `--max-preset ask_before_commands --max-preset-sandboxed full_access`, an agent asks before commands outside, and runs freely inside Silt's sandbox. An agent's own sandbox counts as outside, as Silt can't check what it allows.
- `--sandbox on`: agents run only with their own sandbox on, and fail rather than run without one. Silt's sandbox (below) also counts.
- `--hide-other-workspaces on`: the sandbox also keeps the agent away from Silt's data and other workspaces' folders. It turns the agent's own sandbox on too. Silt's own sandbox always does. It isn't needed to keep history apart: Silt's history tools never show an agent another workspace's threads.
- `--silt-sandbox on`: agents run in Silt's own sandbox (below).
- `--home-locked on`: the workspace's projects keep its server, with no other and not this machine only.
- `--connectors tracker,calendar`: the page connectors its artifacts' pages may call, by name, or `any`. A page calling another is refused. An org's list applies too, so a page may call only what both allow.
- `--computer virtual`: agents may see and drive a computer. `off` is the default; `virtual` gives each thread a desktop in a sandbox of its own, which you grant a run or the thread before an agent uses it; `host` allows your own desktop too, app by app, and never to a run in Silt's sandbox.
  - `--computer-profile`: the format the computer tools mirror. `auto`, the default, gives each model the one it was trained on: Claude's, OpenAI's or Gemini's, and `agnostic` for the rest. `claude`, `openai`, `gemini` or `agnostic` gives every agent that one.
  - `--computer-builtin on`: Claude Code and Copilot use their own computer use instead of Silt's. It drives your real desktop under the CLI's own rules, so it runs only outside Silt's sandbox.
    - Only you can turn it on, in the CLI: in Claude Code with `/mcp` (select `computer-use`, then Enable; macOS only, not with `-p`), in Copilot with `/computer on` (macOS and Windows). `silt claude` and `silt copilot` remind you how when they start.
    - Codex, Gemini CLI and the other agents have none, and get Silt's as the rules above allow. So do Claude Code and Copilot where theirs doesn't run, and runs in Silt's sandbox.
    - With it off, Silt keeps theirs off too, even where you turned it on: Claude Code is denied the `computer-use` server's tools and Copilot runs with `--disable-mcp-server computer-use`.
  - `--computer-sync-screenshots on`: screenshots sync with the thread like other images. Off, they stay on the machine that took them, since Silt can't redact what's on screen: other machines and the hosted app show "Only on laptop" in their place, and an agent resumed elsewhere reads a line of text saying where it is. The rule applies to screenshots taken while it's on.
- `--dictation local`: where dictation may go: `local` (this machine's speech model), `elevenlabs` (ElevenLabs Scribe), both, or `any`. A take through an engine it leaves out is refused, saying which rule, and nothing falls back to the other engine. An org without an agreement with ElevenLabs sets `silt org policy <org> --dictation local`, and its projects' voices stay on members' machines. A Local only workspace allows `local` alone.

A workspace's defaults only preselect. In Settings › Workspaces, under **New threads start with**, choose the agent and permissions new threads and chats start with, and for each agent its model, effort and mode. Silt offers the choices an agent listed when it last ran on this machine, so run an agent once before setting its defaults.

Under **Dictation**, a workspace can choose its own engine rather than this machine's, and for ElevenLabs Scribe a key of its own, such as your employer's ElevenLabs account, kept in this machine's keyring ([Dictation](working-with-agents.md#dictation)).

Rules refuse; they don't just preselect. `silt claude` in a workspace that doesn't allow Claude stops and says which rule, and `silt claude --dangerously-skip-permissions` under a cap does too. So does the web UI, which also greys out what the rules refuse. Silt also passes each agent its own locks: Claude Code gets settings with bypass permissions turned off and its sandbox on, Codex its sandbox and approval modes.

## Files too large to record
A file over the record limit, 100 MiB unless you set another, is in its thread by its path and size only: Silt never reads it, so it isn't stored, uploaded or written on another machine. When its size or modification time changes, the thread records that it changed. Resumed elsewhere, it's left out of the checkout, and that isn't recorded as deleting it.

Diffs mark such a file `unrecorded`, with its sizes, and its page says it isn't recorded. Reverting to a turn, or forking from one, writes the rest and names the files it couldn't: a fork copies one from the thread's checkout on this machine when it hasn't changed since that turn. To record one as it is now, use Record this file on its page, or `silt record <path>` in the thread's checkout. Its earlier versions stay unrecorded.
```bash
silt workspace record-limit                           # this clone's project's limit, and what sets it
silt workspace record-limit --set 500                 # this project's own, on this machine
silt workspace record-limit --workspace Work --set 20 # a workspace's, which its projects take unless they set one
silt workspace record-limit --clear                   # back to the workspace's
```
Raising it records the files now under it at the next scan. Lowering it leaves files already recorded as they are; a later change to one over the new limit is recorded by its size.

## Silt's sandbox
```bash
silt workspace policy Work --silt-sandbox on
```
A workspace with Silt's sandbox on runs every agent Silt starts in it, whichever agent it is and whether it starts from the terminal or the web UI. In the web UI it's **Run its agents in Silt's sandbox**, under Settings › Workspaces › What its agents can reach. One thread can choose otherwise: the shield before the agent's mark in its composer turns the sandbox on or off for that thread and sets what it reaches, starting from the workspace's rules, and **Make it the workspace's** saves the choice back. An org's policy still holds a thread's choice, so a sandbox it requires can't be turned off there. It wraps the whole agent: its tools, its MCP servers and everything they run. It keeps an eager agent away from production, your credentials and the rest of your machine; it doesn't make code the agent wrote safe to run, so review its changes before you trust them. [Silt's sandbox: what it protects, and what it doesn't](sandbox.md) says more.

**Isolation** says what makes the sandbox (`--backend`). For now that's bubblewrap, on Linux, and it's picked once the sandbox is on: Silt uses the system's (`apt install bubblewrap`), or a `silt-bwrap` beside `silt`. Containers and virtual machines are to come, and Settings lists them already. Where it can't be made, agents don't start in that workspace, and the refusal says why. `silt access doctor` checks a machine, and Settings says so too.
- **What it sees:** a root of its own, holding the system and your toolchains read-only, and the thread's checkout and the agent's own folder (such as `~/.claude`) writable. Caches such as `~/.cache`, `~/.npm` and `~/.cargo/registry` are writable too. Of the agent's folder, it sees this project's sessions only, not other projects'.
- **What it never sees:** your SSH, cloud and forge credentials, the agent's stored sign-in, keyrings (the kernel's too) and password managers, the rest of your home folder, your sockets (`ssh-agent`, Docker, D-Bus), and Silt's data. Of the variables in the shell that starts it, only an allowlist goes in: the locale, the terminal and your toolchains' settings, but never one named as a token, key, secret or password (`CARGO_REGISTRY_TOKEN`, `NODE_AUTH_TOKEN`). Those the workspace sets (`silt workspace env`) and those named in `agent-env` in Silt's data go in as well.
- **What it can't change:** the checkout's `.git` itself, its `config`, `hooks` and `commondir`, and `.silt`, which git and Silt would later run outside it; and the agent's settings, memory, plugins, hooks, commands and skills, which the agent would run later outside it. Claude Code's `~/.claude.json` is the run's own copy, so its MCP servers stay as they were.
- **How it reaches Silt:** its hooks and Silt's tools reach the daemon through a socket that answers only for that run. It can't answer its own permission requests or act as you.

What it reaches beyond that is up to the workspace, and applies only with Silt's sandbox on:
```bash
silt workspace policy Work --network full --ranges 10.20.0.0/16 --devices named --device-nodes /dev/ttyUSB0
```
- `--network`: `none`; `gateway`, the HTTP(S) of tools through Silt only, to the hosts `--hosts` names (`*.github.com,registry.npmjs.org`), or any public one; `full` (the default), any public host but never this machine, its networks or cloud metadata; or `host`, this machine's own network, `127.0.0.1` and Silt's web UI included.
- `--ranges`: address ranges full internet reaches past those always blocked, such as a VPN's, a single host (`100.101.102.103`), or `tailscale` (expands to `100.64.0.0/10` and `fd7a:115c:a1e0::/48`).
- `--devices`: `none`, `relayed`, `named` (the nodes `--device-nodes` lists) or `all_usb`. `relayed` is the one to start with: Silt opens each device `--device-nodes` lists on this machine and hands the sandbox a session of it, which outlives the agent's restarts and comes back when the thread is resumed here. A serial port, `/dev/ttyUSB0@115200`, shows up at its own path as a terminal; `adb:SERIAL` gives the sandbox's adb this machine's adb server, filtered so it sees and drives that one device only. The thread's Details, or `silt access show`, lists them, and releasing one ends its session.
- `--ports`, `--paths` (`/path` read-only, `/path:rw` writable), `--gpu on`, `--docker on` and `--ssh-agent on` hand over more of this machine. Docker is root on this machine, and the SSH agent signs as you with every key it holds, anywhere.
- `--nested off` keeps the agent's own sandbox from running inside Silt's.
- A folder `--paths` names is judged where it really is, links followed. It's never handed over when it is, holds or sits in the home folder, Silt's data or a credential's folder (`~/.ssh`, `~/.config`, `~/.aws` and the like): name the project folders themselves. In a writable folder, every git repo keeps its `.git` in place and its git config, hooks and `.silt/` read-only, so nothing the agent does there runs when you next use git. A writable folder is otherwise yours as the checkout is: look at what the agent changed before you run things there. A writable folder too large to look through for repos is left out: name the repos in it, or give it read-only.

### Agents asking for more folders
An agent working across repos, say a library and the app using it, asks for the other folder with Folders, a plugin shipped with Silt and on in every workspace. Its tool, `folders_request`, names the folder, whether it needs to write there, and why. The workspace's folder rules answer first:
```bash
silt workspace policy Work --ask-folders "~/code:ask,~/code/acme:allow:rw,~/code/acme/vendor:never"
```
- Each rule names a root and answers `allow`, `ask` or `never`; `:rw` says writing may be given there. The most specific root wins, and a folder no rule names is asked.
- An org's rules (`silt org policy --ask-folders ...`) are judged on their own and the stricter answer holds, so they only tighten yours.
- What `--paths` never hands over, Folders never does either, whatever the rules say.
- An asked folder waits for you as an approval with the folder where it really is, the repos in it and the agent's reason. Approve it once or for the run (`silt approve <id> --grant run`), for the thread a while (`--grant thread`), or always in the workspace (`--grant workspace`, which adds it to `--paths`).

Nothing changes in the running sandbox. When the agent's turn ends, Silt stops it, starts its sandbox again with the folder at its own path, and resumes its session: in the web UI it's told what's now there and goes on by itself; `silt claude` says so in the terminal and resumes Claude Code. `silt access show <thread>` lists the folders granted, and `silt access unfolder <thread> <path>` takes one back, gone at the end of the agent's next turn. Grants are this machine's: a thread resumed elsewhere starts without them.

### Agents asking for ports
An agent that needs a server on this machine's `localhost`, such as the app's database or the servers its tests start, asks with Ports, shipped with Silt and on in every workspace, the same way. Its tool, `ports_request`, names a port, or local servers (every port but those already running, well-known services' and Silt's own), and why. The workspace's port rules answer first:
```bash
silt workspace policy Work --ask-ports "5432:ask,6379:never,local-servers:allow"
```
- Each rule names a port, or `local-servers`, and answers `allow`, `ask` or `never`; a port no rule names is asked. An org's rules (`silt org policy --ask-ports ...`) only tighten yours. Silt never hands over its own web UI's port.
- Approved always in the workspace (`--grant workspace`), a port is added to `--ports`, and local servers stay granted to its sandboxes.
- The agent is restarted with it when its turn ends, which stops the servers it had started. [Silt's sandbox](sandbox.md#ports-on-this-machine) says what each grant opens on Linux and macOS.

### GitHub through its plugin
The GitHub plugin requires both an enabled workspace and a run inside Silt's sandbox. If `github_repo` is missing, check the shield in the thread's composer. A thread can override the workspace's sandbox setting. Restart the agent after turning the sandbox on.

Outside Silt's sandbox, Git or `gh` may still work using the machine's credentials. The plugin's approval rules don't cover those commands.

To set up the plugin, name the repositories each environment covers, link a credential and enable the plugin in the workspace.
```bash
silt credential add work-github --workspace work --host api.github.com --scheme Bearer --command "gh auth token"
silt plugin environment silt.github acme "acme/*"
silt plugin credential silt.github token work-github --environment acme
silt plugin enable silt.github --workspace work
```
- `github_clone` mirrors a repo for the thread at `/silt/github/<owner>/<repo>.git`, read-only; the agent clones it into its work area, `/silt/work`, and works there.
- `github_push` pushes a branch of its clone: Silt brings the agent's commit into its mirror with git's `upload-pack` alone and pushes exactly that commit, only if the branch is still where it was. The card shows the commits and the files they change.
- Reads go without asking. A push asks; one to the default or a protected branch asks each time; a force-push and a release never go. Issues, comments, pull requests, reviews, merges (bound to the head shown) and workflows ask. `silt plugin rule silt.github push allow --where branch='ada/*'` lets pushes to your own branches go.
- Where it's on, the gateway adds no credential of yours for GitHub's hosts, and `GH_TOKEN`, `GITHUB_TOKEN`, `GH_ENTERPRISE_TOKEN` and `COPILOT_GITHUB_TOKEN` never pass into a sandbox (Copilot's own key goes on at the gateway, for its model only). Anonymous reads of public repos still work.

### A plugin's settings and secrets
- `silt plugin set <id> <key> <value>` sets one of its settings, as its manifest describes it; `--environment` or `--workspace` sets one that differs per environment or workspace, and the plugin's own value holds elsewhere. `null` resets it.
- `silt plugin credential <id> <credential> <name>` gives it one of `silt credential`'s; `silt plugin secret <id> <credential>` keeps one of its own instead, read from stdin into the keyring, or printed by `--command`. Either way Silt adds it to the plugin's requests to the hosts its manifest names, and the plugin never sees it.
- `silt plugin update <id>` lists the commits since the one installed, and asks again for whatever the new version adds. `silt plugin dev <folder> --watch` builds a plugin you're writing again whenever it changes.

### An org's plugins
An org's policy can say which plugins its members' workspaces have, and hold their calls:
```bash
silt org policy --plugin-install acme.deploys=https://git.acme.dev/deploys#4f1c2a9 \
  --plugin-allow publisher:silt,acme.deploys --refuse-opaque \
  --plugin-rule "silt.github:push:branch=main=never"
```
- `--plugin-install` installs a plugin from git at that commit on every member's machine, on and locked in the org's workspaces; it's built offline in a sandbox, as any plugin from git is.
- `--plugin-allow` lets only those plugins be on: an id, `publisher:<name>` or `git:<url>`. `--plugin-pin <id>=<version>` lets one run at that version only.
- `--refuse-opaque` refuses every call with an effect Silt can't check, and `--refuse-reach` refuses widening a sandbox, Folders' included.
- `--plugin-rule` asks or nevers a plugin's action, for every call or those matching a field; an org can't allow, so its rules only tighten its members'.

### Credentials the sandbox never sees
A sandbox holds no credentials of yours. Silt's gateway adds them on the way out instead, only for the workspace's agents and only to the host and paths you name:
```bash
silt credential add work-github --workspace work --host api.github.com --scheme Bearer --command "gh auth token" --placeholder GH_TOKEN
printf %s "$TOKEN" | silt credential add work-registry --workspace work --host npm.acme.dev
```
- The secret is printed by `--command`, run on this machine outside the sandbox as each run starts, or read from stdin and kept in the system's keyring.
- `--header` and `--scheme` say how it's sent (`authorization` and `Bearer`, say); `--path` limits it to requests under a path.
- `--placeholder` sets a variable in the sandbox to `silt-placeholder`, for tools that want one before they send anything.
- `silt credential list` lists them without their secrets, and `silt credential remove` removes one.

The agent's own model key, such as `ANTHROPIC_API_KEY`, `OPENAI_API_KEY` or `GEMINI_API_KEY`, goes on at the gateway the same way: the sandbox holds `silt-placeholder` in its place. A sign-in kept in the agent's own folder, such as Claude Code's subscription, isn't shown in the sandbox, so an agent there signs in with a key. Under "through Silt only" with a list of hosts, the agent still reaches its own model's.

The sandbox's tools reach the gateway as their proxy (`HTTPS_PROXY`), and trust its own certificate authority, whose key never leaves Silt's data. It reads only requests to hosts it holds a credential for, and passes the rest through unread.

### Credentials handed to the agent
Some credentials aren't yours and can't go through the gateway, such as a lab's shared SSH key that everyone on the team already has. You can hand one to a workspace's agents yourself; then the agent holds it:
```bash
silt workspace policy cc --silt-sandbox on --ranges 10.110.20.0/24
silt credential hand lab-ssh --workspace cc --file '~/.ssh/id_ed25519=./lab-key' --file '~/.ssh/config=./lab-ssh-config'
```
- Each `--file` is `<path in the sandbox>=<file here>`, read now and kept in the keyring; `--command <path in the sandbox>=<command>` prints it instead, outside the sandbox, as each run starts. `~/` is the home folder.
- As each sandboxed run starts, Silt writes its own copy of each file, readable by you alone, outside the checkout and your home folder, and shows it read-only at its path. The copy is removed when the run ends. The rest of `~/.ssh` stays hidden, and a path inside a folder handed in from this machine, such as the checkout, is refused.
- Every sandboxed agent in the workspace can read it, use it and send it anywhere its network reaches, so hand over only what's meant to be shared and can be changed, never your own keys. It reaches only what the workspace's network rules reach; handing it opens nothing.
- `silt credential list` marks it "the agent holds this", the thread's Access lists it, and `silt credential remove` removes it. On macOS it isn't handed to runs yet.

A workspace's rules, or its org's policy, can expect one, so everyone on the team is told when theirs is missing and how to add it, or refuse them altogether:
```bash
silt org policy connectedcars --expect-handed lab-ssh="the shared labgrid key, from the labgrid client image" --refuse docker,ssh_agent
silt org policy acme --refuse handed
```
A refusal wins over an expectation. The secret itself is never in a policy.

### Plugins: production through Silt
A sandboxed agent holds no production keys, so it reaches production, test fleets and other systems only through a plugin: a WebAssembly component Silt runs on this machine, outside the sandbox, for the workspaces it's on in. [Plugins](plugins.md) says how they work, are added and updated, and [Writing a plugin](writing-plugins.md) how to make one. `silt plugin list` shows them; Silt ships these, and `silt plugin add <git-url>#<tag>` adds others:

| Plugin | What it gives agents |
|---|---|
| `silt.folders` | asking for more folders (above); on in every workspace |
| `silt.github` | clones, pushes and GitHub's API (above) |
| `silt.graphql` | `graphql_query` and `graphql_mutate` to an API you set per environment |
| `silt.ports` | asking to reach ports on this machine's localhost (above); on in every workspace |
| `silt.ssh-commands` | `ssh_commands_run`, one command on the hosts you set |

An MCP server's tools come from [MCP servers](plugins.md#mcp-servers) rather than a plugin, whether the agent is sandboxed or not.

```bash
silt plugin environment silt.graphql prod prod
silt plugin set silt.graphql endpoint https://api.fleet.example/graphql --environment prod
silt plugin set silt.graphql data '["location"]' --environment prod
silt plugin secret silt.graphql token --environment prod --command "fleet token"
silt plugin enable silt.graphql --workspace work
```
- GraphQL API reads each document itself, so a mutation sent as `graphql_query` is refused. `data: ["location"]` keeps location out of what reaches the agent: a request selecting fields such as `lastPosition` or `lat` is refused before it's sent, and a result carrying coordinates, NMEA, GeoJSON, GPX or KML is kept, whoever approved the call. `graphql_schema` keeps the API's schema from introspection, so a field whose type carries location, a `GeoPoint` or a type of `lat` and `lng`, is refused whatever it's called.
- Rules for GraphQL API match the root fields a document runs, never the name the client gave its operation: `silt plugin rule silt.graphql mutate allow --where root_field=addUnitDebugCommand --environment staging` lets that mutation go there however it's named or aliased, and a change goes only when every root field it runs is allowed. With the schema kept, a change to a root field it lacks is refused.
- `silt plugin set silt.graphql direct true --environment prod` lets the workspace's sandboxes query it straight through Silt's gateway too, which reads each request: queries go, a mutation only when your rules for `mutate` allow every root field it runs, others are refused, the data rules hold both ways, and what it can't read, a persisted query's hash, an upload or a subscription's socket, is refused.
- SSH commands runs `ssh_commands_run` on the hosts its `targets` name, through your own `ssh` in batch mode. Silt can't check what a command does, so its cards say so.
- A plugin's credential is added by Silt to its requests, and the plugin never sees it: one of `silt credential`'s (`silt plugin credential`) or its own (`silt plugin secret`).
- A plugin is on only in the workspaces you turn it on in, so your personal projects never get your work's.

Where an environment's rule is `ask` (changes are, unless you say otherwise), the call waits for you. Silt keeps its own copy of the request, and shows it to you with whatever would hide its meaning made visible:
```bash
silt approvals
silt approve 3
```
- Only that copy runs, once, after you approve it; the agent can't change it afterwards or reuse it for another call. An approval answers what you were shown: an answer naming another request is refused. It expires after 15 minutes.
- `silt approve` asks on a terminal, which an agent doesn't have; `--reject` refuses the call. In the web UI it's a card in the thread and in Needs you.
- Approving can also grant calls like it, the same action of the same plugin, for the rest of the run (`--grant run`) or for the thread a while (`--grant thread --minutes 60`). A fork starts with none. An action its plugin marks `once`, as GitHub's pushes to the default branch, allows no grant: each is approved on its own. `silt revoke <grant>` ends one.
- Rules are yours to set per action: `silt plugin rule <id> <action> allow|ask|never`, with `--where field=pattern` for some calls only and `--environment <name>` for one environment's. A never from any rule wins. A field can hold several values, as each root field a GraphQL change runs: the call is allowed only when every value is.
- A call that was sent but whose end Silt didn't see, the daemon stopping included, reads as *outcome unknown*, and isn't sent again by itself.
- The agent waits on a call it was told is pending with `silt_plugin_wait`.
- `silt access show <thread>`, or the thread's Details, lists every call, how it ended, the grants in force and what the gateway refused.

An agent outside Silt's sandbox runs as you, and could answer its own approvals through Silt's socket: approvals hold only for sandboxed runs.

An org caps these with `silt org policy --network`, `--devices`, `--refuse docker,ssh_agent,handed` and `--no-nested`.

Silt's sandbox needs bubblewrap, and pasta for full internet: Silt uses the system's (the `bubblewrap` and `passt` packages), or `silt-bwrap` and `silt-pasta` beside `silt`, which `scripts/build-sandbox-tools.sh` builds statically. On Ubuntu 24.04 and later, bubblewrap needs its AppArmor profile, installed once with root. `silt access doctor` checks all of this, and says how to fix what's missing.

On macOS, Silt's sandbox is Seatbelt, through `sandbox-exec`, with a profile written from the same rules: the Isolation picker's Seatbelt, `--backend seatbelt`, which is what an unset backend means there. There's no root of its own there: the profile closes your home folder and Silt's data but for what the rules name, and the run gets its own `TMPDIR`. Full internet goes through Silt's gateway, as HTTP(S) only, on a port of this machine's loopback that answers only with the run's password; a relayed serial port is a terminal whose path `SILT_SERIAL_PORTS` gives, and adb finds its filter through `ADB_SERVER_SOCKET`. An agent's own sandbox can't run inside Silt's there. macOS's sandbox is new and less tried than Linux's: `silt access doctor` checks it.

Where neither can run, or on Windows, `--sandbox on` asks for the agent's own instead, which not every agent has:

| Agent | Its own sandbox | Hide other workspaces' files |
|---|---|---|
| Claude Code (`silt claude`) | yes | yes |
| Codex (`silt codex`) | yes | no |
| Gemini CLI (`silt gemini`) | yes | no |
| Copilot, Antigravity, OpenCode, and agents run from the web UI | no | no |

An agent with no sandbox of its own is refused there where the rules require one.

Content the agent writes in the checkout is untrusted once it leaves the sandbox: review a `Makefile`, a script or a package's hooks before you run them outside it.

## An org's policy
An org's admins can set the same rules on their server, in the Org page's Policy section, or with `silt org policy`. A server is one org, so they apply to every member's workspace bound to that server, together with the member's own rules: the stricter of each wins, so a member can add to the org's rules but never loosen them. Computer use stays each member's choice: `silt org policy --computer virtual` is the most a member may turn on, `--computer-profile` chooses the format for everyone, and `--refuse-computer-builtin` and `--refuse-screenshot-sync` refuse those two. A machine fetches the policy when it signs in and with each listing, and starts no agent in the workspace before it has.

## An org's workspace
Signing in to a server makes a workspace for its org, named after it and bound to it. Each server gets its own. Default keeps the server it synced with before, and stays yours.

The org's admins claim the remote patterns of its projects:

```bash
silt org claim 'github.com/acme/*' 'gitlab.acme.dev/**'
silt org unclaim 'gitlab.acme.dev/**'
```

- A project a claim matches is in the org's workspace on every member's machine, whatever folder it's cloned in. Putting it in another workspace is refused, and so is a workspace's own rule that would take it.
- Its threads sync with the org's server, or stay on the machine (`silt project home local`), and never go to another server.
- The server sets the workspace's name, its server and its claims. They show read-only in Settings › Workspaces, and `silt workspace remove` refuses the workspace. Its variables, rules of your own and stricter policy are yours to change.
- The org's admins preselect what its new threads start with: the agent, the permissions, chats' permissions and the design system (`silt org defaults`, or Settings › the org › Policy). They're only preselected: change one in the workspace and it stays yours, while those you left follow the org's. Settings › Workspaces says which are the org's.
- One server's claims never overlap. Two servers' can: the project is in the workspace of the server signed in to first, and both orgs' policies apply to it, the stricter of each.
- Signing out keeps the workspace and the last policy and claims it fetched, so signing out never loosens the rules.

## Leaving an org
```bash
silt org leave
silt org leave --server https://silt.acme.dev
```
Or **Leave** on the org's workspace in Settings › Workspaces. Leaving takes effect on this machine at once, online or not:
- the org's policy stops applying here, and its workspace becomes yours: its claims become your own rules, and you can change or remove it;
- this machine forgets its sign-in to the server, so nothing more of yours goes there. What it hadn't pushed stays on it, and what the server holds of your threads stays there;
- the machine keeps the leave, and tells the server when it next reaches it. The server then signs out your other devices and browsers, and shows its admins that you left.

An admin removing you does the same, and each of your machines frees the workspace at its next fetch.

## Agent accounts
An agent can be signed in more than once, such as your own Antigravity and the one your employer gives you. Each sign-in is an account, with a home of its own for the agent's sign-in, settings and transcripts:
```bash
silt account add agy:acme --label Acme --colour slate
silt account sign-in agy:acme
```
- Every agent has a `default` account: its own folder in your home, as before. Someone with one account per agent sees nothing of accounts.
- `silt account add` keeps the account's home in Silt's data, under `accounts/`, or in a folder you already have with `--home ~/.config/work/claude`. `silt account sign-in` starts the agent there, for you to sign in. From the web UI, Settings › Agent accounts lists them, with whether each is signed in, and adds, signs in and removes them.
- Its colour tints the agent's icon wherever the account shows, so a thread on Acme's Antigravity looks unlike one on yours. A new account takes the colour of your other accounts with its name.
- Claude Code, Codex, Qudiks, GitHub Copilot, Gemini CLI and Antigravity take accounts in homes of their own. Antigravity would keep every account's sign-in in your OS keyring under one entry, so Silt tells it to keep an account's in a file in that account's home instead; your own Antigravity keeps its sign-in where it always did. A Copilot account that isn't signed in yet would run on your own Copilot sign-in from the keyring, so Silt starts it only once it's signed in as itself.
- An account can sign in with a model API key instead, kept in the keyring or printed by a command when a run starts: `silt account add opencode:work --key < key.txt`, or `--key-command "op read op://work/openrouter/key"`, with `--key-variable OPENROUTER_API_KEY` for the variable the agent reads. OpenCode, which keeps its sign-in where no home moves it, has accounts this way only. `silt account key opencode:work` keeps a new one.
- Settings › Agent accounts signs an account in from its row, with the agent's own sign-in, in the account's home. Silt learns how an agent signs in the first time one asks in a thread; until then, and for an agent that signs in only by itself, start it once on that account in a thread or a chat.
- Each account keeps the models and effort levels it last offered, so the picker offers your Max plan's to your own Claude Code and the company key's to Acme's. Copilot's plan usage is read with each account's own GitHub sign-in.

**Every workspace may use every account until its rules say otherwise.** Restrict one to its work in the workspace's rules, and choose the one its agents start on:
```bash
silt workspace policy Work --agents agy:acme,claude:acme
silt workspace account Work agy:acme
silt workspace policy Personal --agents agy:default,claude:default,codex
```
- An agent starts on the account you name (`silt agy --account acme`, or the picker in the web UI); else the one Work's default names; else the only one its rules allow; else its `default`. A rule that refuses the account refuses the start, saying which rule.
- In Settings › Workspaces, the Agents rule lists each account as a chip of its own. With every account of an agent ticked, accounts you add to it later are allowed there too.
- A thread records the account it ran on. Resuming or forking it goes on on that account, as its conversation is in that account's home. Another machine goes on on its own account of that name; without one, it offers to add it and sign in, or to go on on another account the workspace allows, starting from the thread's history.
- An agent asked by another (`silt_ask`) and Auto's judge take the account named the same as their caller's first, so an ask from Acme's work stays on Acme's accounts.
- In an isolated workspace (`--hide-other-workspaces on`), the sandbox also hides the homes of accounts another workspace starts on, or its own rules refuse.
- A workspace's own `CLAUDE_CONFIG_DIR`, `CODEX_HOME`, `COPILOT_HOME` or `GEMINI_CLI_HOME`, set with `silt workspace env`, became an account in the same folder, that workspace's default, when Silt first started with accounts. Other variables stay as they were.

For Antigravity, Google's terms forbid sharing or pooling an account between people, and rotating several consumer accounts. A personal account beside one your employer provides is a different case: your employer's agreement is the one to check. Silt doesn't police which accounts are signed in ([Google's Antigravity Additional Terms](https://antigravity.google/terms/)).

## What workspaces can't stop
Silt enforces the rules for every agent it starts: from `silt <agent>`, `silt resume`, the web UI, the hosted app and phones. It can't stop anyone running `claude` or `copilot` without Silt.

Silt's history tools answer an agent only about its own workspace, whatever its rules. Without a sandbox, though, an agent runs as you and could still read Silt's files and your credentials directly. Silt's sandbox, or **Hide other workspaces' files** with the agent's own, is what keeps it out.
