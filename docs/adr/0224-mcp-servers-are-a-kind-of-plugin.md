# 0224: MCP servers are a kind of plugin, signed in to by Silt, and an agent may propose one

- Status: accepted
- Date: 2026-12-16
- Amends: [ADR 0104](0104-one-plugin-model.md) (plugins get kinds; Local MCP and Remote MCP hold several servers, sign in with OAuth and give their tools under their own names; a local server may run outside a sandbox, as the person), [ADR 0093](0093-silt-sandboxes-the-agents-it-starts.md) (an MCP server plugin reaches unsandboxed runs too), [ADR 0080](0080-a-page-calls-mcp-servers.md) (page connectors become MCP server plugins)
- Builds on: [ADR 0065](0065-workspaces.md), [ADR 0102](0102-agents-ask-for-folders.md), [ADR 0161](0161-computer-use.md)

## Context
Adding an MCP server for an agent can't be done in Silt without knowing where to look. In a real chat on Windows, the person asked Antigravity to use ElevenLabs' hosted MCP server:
1. The agent had to find `agy mcp add` on its own.
2. The server takes only OAuth. The agent asked the person to type `/mcp` and sign in, and in Silt's chat `/mcp` reached the agent as a message.
3. The person had to open a terminal, run `agy`, sign in there and come back.

Silt has three places for MCP servers, unrelated to each other:
- **Page connectors** (ADR 0080), in Settings › Artifacts, are for artifact pages only.
- **The Local MCP and Remote MCP plugins** (ADR 0104):
  - Each holds one server, set with `silt plugin set`.
  - Remote MCP sends a static bearer token, so a server that needs OAuth can't be used.
  - The agent sees `remote_mcp_tools` and `remote_mcp_call`, not the server's tools.
  - Plugins are for sandboxed runs (#555). Every run on Windows is unsandboxed, and so never gets them.
- **Each agent CLI's own configuration:** Silt never sees it, and can't sign in for it.

Plugins otherwise do one job today: they're how a sandboxed agent reaches what its sandbox keeps out, such as folders, GitHub and SSH commands. An MCP server the person names is a different thing. It gives an agent new tools whether it's sandboxed or not.

## Decision
**Plugins get kinds.** A manifest says `kind`:
- **`mcp-server`:** the tools of an MCP server the person names, for agents and pages. Local MCP, Remote MCP and any plugin that wraps a server of its own.
- **`sandbox-extension`:** how a sandboxed agent reaches what its sandbox keeps out. Folders, GitHub, GraphQL API and SSH commands. A manifest without `kind` is one, as every plugin so far is.
- Later kinds, such as themes, add their own value.

Settings › Plugins shows one tab per kind, MCP servers first. The kinds reach different runs:
- **An MCP server reaches every run** in the workspaces it's on in, sandboxed or not. Its calls go through Silt either way, so its credential is never the agent's.
- **A sandbox extension reaches sandboxed runs only** (#555). An unsandboxed agent already reaches what it opens.

**An MCP server plugin holds several servers.** Each server added to Local MCP or Remote MCP is its own entry, with:
- a name, which is what the agent sees its tools under;
- its settings (a URL, or a command and the hosts it reaches);
- its credential;
- its rules, for each tool;
- the workspaces it's on in;
- whether pages may use it.

Adding a server doesn't install anything: the plugin is shipped once, and a server is a set of its settings.

**The daemon runs the servers itself, not the WebAssembly host.**
- **Why:** the host starts a local server's process, or opens a new HTTP session, for every call, and ends it after. A server that drives an app, or an agent making dozens of calls, needs a client that stays up.
- **How:** the daemon's own MCP client, which page connectors already used (ADR 0080), keeps each server running while it's used. It keeps the list in `mcp-servers.json` in Silt's data, which `page-connectors.json` becomes.
- **What's shared with plugins:** approvals, grants, rules and the person's view of calls. An agent's call is a plugin call of its own kind, so Approvals, Access and `silt approve` show it as they show a plugin's.
- **What's the plugins':** the shipped Local MCP and Remote MCP plugins, with one server each, give way to servers, and their settings move over (#949).

**A local server runs in its own sandbox, or as the person.** Local MCP asks where each server runs:
- **In its own sandbox,** the default where Silt has one (ADR 0104's `mcp-process`):
  - its own folder;
  - a network only to the hosts it's given, through the gateway;
  - no other file of the person's.
- **As you, outside the sandbox.** The person chooses this for each server. The server runs as an unsandboxed agent does:
  - **What it reaches:** the person's files, their network and the machine's loopback. That's what a server driving a running app needs: Blender's or Unreal Engine's MCP server talks to the editor on `localhost`, which a sandbox always blocks.
  - **Its environment:** only the variables every program needs, and those the person names for it, as page connectors' servers get today.
  - **How it's marked:** "Runs as you" wherever the server shows, and its calls are opaque (ADR 0104).
  - **Where it's the only choice:** on Windows, and wherever else Silt has no sandbox. There it's marked so, rather than refused.
- **Its tools still go through Silt.** Each call is asked until its tool is allowed, even from an unsandboxed agent. A sandboxed agent may call such a server too: the person chose to let its workspace reach it.
- **Rules can refuse it.** A workspace's rules and an org's policy can refuse local servers that run as the person (`refuse` takes `local-mcp-as-you`), and the server is then off there.

**Agents see a server's tools by their own names.**
- A run gets one stdio entry per server in its MCP configuration, `silt mcp --server <name>`, beside `silt` and `computer` (ADR 0161). Its tools read as `mcp__elevenlabs__creative_generate_in_flow`, with the server's own descriptions and schemas.
- The entry is a proxy to the daemon, scoped by the run's token to its workspace. The daemon decides each call by the tool's rule, asks the person when it says so, and runs it on its client of the server, with the credentials it keeps.
- A call that waits on the person longer than an agent CLI waits for a tool hands its wait to `silt_plugin_wait`, which gives back the server's whole result, images included.
- A tool the server marks `readOnlyHint: true` is allowed. Every other tool asks until the person allows it, and the card offers "Allow `<tool>` from now on". The server's annotations still aren't trusted to say what a call does (ADR 0104): they only set the default.

**Silt signs in.** A Remote MCP server may take OAuth instead of a token. Silt runs MCP's authorization flow from the daemon:
1. **Discovery.** The server's 401 names its protected resource metadata, which names its authorization server.
2. **The client.** An authorization server only lets in a client it knows. Silt tries three ways to become one, in order:
   - **A client ID metadata document.** The client ID is an HTTPS address, and the authorization server fetches the JSON there: the client's name and the addresses it may redirect to. ElevenLabs takes only this way.
     - **One for every install:** `https://urcra.github.io/silt/oauth/client.json`, published by GitHub Pages from the repository's `gh-pages` branch, which holds nothing else Silt needs.
     - **Nothing secret in it.** It names Silt and allows only loopback redirects, so a sign-in through it can only come back to the person's own machine. An authorization server allows any port on a loopback address (RFC 8252), so the daemon's port isn't listed.
     - **Others' own:** a fork or an org can publish its own and point Silt at it in Settings.
     - **Moving it, for a site of Silt's own later:**
       - Silt keeps, with each sign-in, the client ID it was made with, and refreshes with that ID.
       - A new address therefore only changes which ID new sign-ins use.
       - The old document stays published as long as sign-ins made with it may still be refreshed.
   - **Dynamic registration,** where the authorization server offers it: Silt registers itself on this machine and keeps the client ID it gets.
   - **A client ID the person pastes,** given to them by the service.
3. **Signing in.**
   - PKCE, with the redirect back to the daemon on loopback.
   - The UI opens the authorization page in the browser: the desktop app in the system browser, the web UI in a new tab.
4. **Keeping it.**
   - The access token and refresh token go to this machine's keyring. The daemon refreshes them.
   - A server whose refresh fails shows "Sign in again". An agent's call to it then answers that the person must sign in, in Silt, and the chat shows a card with Sign in.

A token pasted into the keyring stays as it is today, for servers that take one.

**Adding a server.**
- **In Settings › Plugins › MCP servers › Add a server:**
  1. The person pastes a URL or a command.
  2. Silt probes it: for a URL, whether it answers, needs a token or needs signing in; for a command, it asks where the server runs.
  3. Silt asks for the token, or signs in, as the server needs.
  4. It lists the server's tools.
  5. The person picks the workspaces it's on in.
- **Import from your agents:** this lists the servers already in Claude Code's, Antigravity's, Gemini's, Codex's and Copilot's configuration. It generalizes ADR 0080's import from Claude Code. Each comes in with its URL or command; a secret is never copied, and a server that needs signing in asks for it.
- **`silt mcp-server add <name> <url|command>`**, with `list`, `sign-in` and `remove`.

**An agent may propose a server, and the person decides.**
- **The tool.** `silt_mcp_add` takes a name, a URL or a command, and why. It returns only once the person has decided, as `silt_plugin_wait` does.
- **The card.** The chat shows a card with the server, its host, what it needs (signing in, a token or nothing), and the thread's workspace it would be on in. It offers Sign in and add (or Add), and Not now.
- **Approving:**
  - Silt adds the server, on in the thread's workspace.
  - It restarts the thread's agent with the server, resuming its session so the conversation is kept, as a folder an agent asked for does (ADR 0102).
  - The agent's next turn starts with the tools there.
- **Not now** tells the agent no, and it may not propose the same server again in that thread.
- **The agent can't add a server by itself.** Silt's instructions tell agents to propose one, rather than editing their CLI's configuration.

**Page connectors become MCP server plugins.**
- **The migration:** `page-connectors.json` turns into servers of Remote MCP (a URL) or Local MCP (a command), with pages on and no workspace for agents.
- **Pages' consent:** each tool's tick for pages, the per-artifact consent and confirming each action stay as ADR 0080 has them, now on the server's page.
- **Settings › Artifacts › Connectors** goes, pointing to Plugins.

**Servers stay per machine.**
- Their settings and credentials are this machine's, and never sync, since commands and sign-ins are per machine.
- A thread handed to a machine without a server its agent used says so in the chat, with Add a server.

**Agents' own configuration is left alone.** An unsandboxed agent still gets the servers its CLI's own configuration names, as today. Silt neither reads them at a run's start nor writes them.

## Consequences
- **Any agent on any system gets an MCP server the same way**, Windows included, and signs in once in Silt rather than once per CLI.
- **A token never reaches an agent,** sandboxed or not. Even an unsandboxed agent can't read a sign-in Silt holds.
- **Silt is an OAuth client.**
  - It publishes a client ID metadata document from the `gh-pages` branch, and keeps refresh tokens in the keyring.
  - That document is never deleted. Taking it down would break every sign-in made with it, so a site of Silt's own adds a second document rather than replacing it.
  - A service that accepts neither those documents nor dynamic registration needs a client ID from the person.
- **Every call to an MCP server runs through the daemon.** A slow server holds the call, not the daemon's turn: calls run outside the core, as plugin calls do.
- **A local server that runs as the person is as trusted as the agent outside the sandbox.**
  - It can read and send anything the person can. Silt only decides which agents reach its tools, and asks before each call.
  - **Amends ADR 0104:** a plugin's process no longer always runs in a sandbox, so an org that wants that refuses `local-mcp-as-you`.
  - It's what makes Blender, Unreal Engine and other apps on the machine reachable, and local servers on Windows at all.
- **Page connectors' local servers keep running as the person,** as they do today: the migration marks them "Runs as you", and the person can move each into its own sandbox.
- **`sandbox-extension` is a manifest's default kind,** so the plugins out there keep working as they are.
