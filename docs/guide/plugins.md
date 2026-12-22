# Plugins and MCP servers

Silt runs WebAssembly plugins on this machine, outside the agent's sandbox. The [workspace settings](workspaces.md) control which plugins are enabled. Which tools an agent gets depends on the plugin and how the agent started.

- **Sandbox extensions** such as [GitHub](workspaces.md#github-through-its-plugin) give their tools only to agents running in Silt's sandbox in a workspace where the plugin is enabled.
- **[MCP servers](#mcp-servers)** give their tools to both sandboxed and unsandboxed runs in the workspaces you choose.

An agent outside Silt's sandbox may still use GitHub through Git or the GitHub CLI (`gh`). Those commands use the access available to the agent on the machine. The GitHub plugin's rules apply only to calls through the plugin.

## Where plugins come from
- **Shipped with Silt:** Folders, GitHub, GraphQL API, Ports and SSH commands. They update with Silt. The Local MCP and Remote MCP plugins became [MCP servers](#mcp-servers): one set up is moved over, with its command, hosts, URL and token, the first time Silt starts.
- **Git:** `silt plugin add <git-url>#<tag>`, or Settings › Plugins › Add from git. Silt clones it with your own git sign-in, shows everything it gets before anything of it is built or run, and builds it offline in a sandbox that sees only the repository.
- **A folder you're writing one in:** `silt plugin dev <folder>`, with `--watch` to build it again on every change ([Writing a plugin](writing-plugins.md)).
- **Your org:** its policy can install plugins from git at a commit on its members' machines, on and locked in its workspaces ([Workspaces](workspaces.md#an-orgs-plugins)).

`silt plugin list` lists them, and Settings › Plugins in the web UI shows them by where they came from. Each has a page: what it does, how it works, its settings, what runs without asking, whether it loads, and its calls in every thread.

A plugin is on only in the workspaces you turn it on in: `silt plugin enable <id> --workspace <workspace>`, or its row's workspaces in Settings › Plugins.

## Every plugin is built the same way
Silt's own plugins are built exactly as anyone else's: the same manifest, the same API, the same host. A plugin's manifest, `silt-plugin.toml`, declares everything it can do:
- **its capabilities,** such as `http` to the hosts it names, `git`, `ssh` or a local MCP server's command, each with its reason;
- **its credentials,** which Silt adds to its requests to those hosts only;
- **its actions,** each a read or a change, allowed, asked or never by default;
- **its settings,** which Silt checks against what it says each is.

What a plugin doesn't declare, it can't do: it sees no files beyond its own folder, opens nothing but what its capabilities allow, and runs with limits on memory and time.

## Each call, shown before it runs
A plugin prepares each call first: a card that Silt draws, and the exact requests it will send. Your rules decide it:
- **allowed** runs it;
- **asked** shows you the card, in the thread and under Needs you, with every effect it lets through. Approving can also allow calls like it for the run, for the thread a while, or always, by a rule of yours;
- **never** refuses it, and a never from any rule wins.

The call then runs with only what was approved getting through: a request that differs by a byte is refused. What Silt can't check, a TCP connection, an SSH command or a local MCP server's work, is labelled so on the card, and an org can refuse it outright.

`silt plugin rule <id> <action> allow|ask|never` sets your rule for an action, with `--where field=pattern` for some calls only and `--environment <name>` for one environment's. Where a call's field holds several values, as each root field a GraphQL change runs, it's allowed only when every value is. A publisher you don't trust yet has each of its actions ask, whatever its defaults say; `silt plugin trust <publisher>` trusts it.

## Updates
A plugin added at a tag is offered the highest version tagged since; one added at a branch, its newest commit; one pinned to a commit stays there. Silt looks daily and when Settings › Plugins opens, and says what came in and what the new version asks for that the installed one doesn't. Nothing updates until you say so:

```sh
silt plugin update acme.deploys
```

shows the commits since, and asks you to agree to what it adds; `--yes` agrees. The update is built from the commit shown and no other.

## Removing one
`silt plugin remove <id>` removes a plugin and what it kept. Silt's own can only be turned off, and an org's stay as its policy says.

## MCP servers
By default, an MCP server you set up in Silt gives its tools to every agent Silt starts in the workspaces you turn it on in, sandboxed or not, under the server's own name: Blender's tools read as `mcp__blender__…` to Claude Code, Codex, Gemini, Antigravity, Copilot and OpenCode alike. Silt runs the server on this machine and each call goes through it, so a token the server needs stays in this machine's keyring and never reaches an agent.

**Settings › Plugins › MCP servers** lists them, each with how it's signed in, its tools and the workspaces it's on in, which its chips turn on and off.

For a server you use occasionally, open its settings, select the workspaces where you need it and turn on **Off by default**. In a new or existing chat or project thread, open **MCP** in the composer to choose servers. The number shows how many are on. **Use defaults** clears this thread’s choices on this machine. Turning a server off blocks new calls immediately. Choose **Restart agent** to refresh a running agent’s tool list after a change.

- **Add a server** takes a URL or the command that starts one, and a name. Silt asks a URL what it needs: nothing, a token, which it keeps in the keyring, or signing in, which opens the service's page in your browser and waits until you're back. A command asks where it runs: in its own sandbox, reaching only the hosts you name, or as you, outside the sandbox, where Silt has no sandbox the only choice. Then it lists the server's tools, each allowed, asked or never, and you pick its workspaces, the one you're in to start with.
- **Import from your agents** lists the servers Claude Code's, Antigravity's, Gemini's, Codex's and Copilot's configuration names, and **Use in Silt** adds one the same way, its secrets left where they are.
- **A server's page** shows its sign-in, with **Sign out** or **Sign in again** when it expired, how agents see it, each tool's rule and which tools pages may use, and **Remove**.

```sh
silt mcp-server add elevenlabs --url https://api.elevenlabs.io/v1/mcp --workspace Personal
silt mcp-server add blender --workspace Personal -- uvx blender-mcp
silt mcp-server add fetch --sandboxed --host example.com --workspace Personal -- uvx mcp-server-fetch
silt mcp-server secret tracker Authorization < token.txt
```

- **A local server** is the command after `--`. It runs as you, outside the sandbox, so a server that drives an app on this machine, such as Blender or Unreal Engine on `localhost`, reaches it. It gets only the environment variables every program needs, and those you name with `--env`.
- **A local server in its own sandbox,** with `--sandboxed`, gets its own folder, `mcp-servers/<name>/` in Silt's data, as its home, sees its program read-only, and reaches no other file of yours. It has no network but to the hosts you give it with `--host`, through Silt's gateway. Silt has no sandbox on Windows yet, nor where bubblewrap can't run, so there it can't run and says so: run it as you instead. `silt mcp-server list` says where each runs.
- **A remote server** is its Streamable HTTP URL. `silt mcp-server secret` keeps a header it needs, such as its token, in the keyring.
- **Signing in:** a server added with `--oauth` is signed in to by Silt. `silt mcp-server sign-in <name>` opens the service's page in your browser, which comes back to Silt on this machine; the tokens stay in the keyring and Silt renews them. Where the service takes neither Silt's client document nor registering Silt, give the client ID it gave you with `--client-id`. `silt mcp-server list` shows which need signing in, and an agent calling one that does is told to ask you.
- **From your agents:** `silt mcp-server import` lists the servers Claude Code's, Antigravity's, Gemini CLI's, Codex's, Copilot's and OpenCode's own configuration names, and where each is; `silt mcp-server import <name>… --workspace <workspace>` sets them up here. A server comes with its URL or command, and the environment variables it's given by name only: a secret is never copied, so keep a token it needs with `silt mcp-server secret`.
- **Where it's on:** `silt mcp-server enable <name> --workspace <workspace>` and `disable`. Agents started there from then on get its tools. `silt mcp-server list` names each server and where it's on.
- **What a call does:** a tool the server marks as only reading runs, and any other waits for your approval, in the web UI's approval card or `silt approve`, as a plugin's does. `silt mcp-server tools <name>` lists the tools with what each does, and `silt mcp-server rule <name> <tool> allow|ask|never|default` sets your own. Approving with `--grant always` allows the tool from then on.
- **Artifact pages** reach a server's tools only where you tick them for pages, and every action is confirmed in the page ([Artifacts](artifacts.md)).
- **Each machine has its own servers.** They don't sync.
