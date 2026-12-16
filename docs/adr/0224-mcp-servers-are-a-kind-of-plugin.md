# 0224: MCP servers are a kind of plugin, signed in to by Silt, and an agent may propose one

- Status: proposed
- Date: 2026-12-16
- Amends: [ADR 0104](0104-one-plugin-model.md) (plugins get kinds; Local MCP and Remote MCP hold several servers, sign in with OAuth and give their tools under their own names), [ADR 0093](0093-silt-sandboxes-the-agents-it-starts.md) (an MCP server plugin reaches unsandboxed runs too), [ADR 0080](0080-a-page-calls-mcp-servers.md) (page connectors become MCP server plugins)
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

**Agents see a server's tools by their own names.**
- A run gets one stdio entry per server in its MCP configuration, `silt mcp --server <name>`, beside `silt` and `computer` (ADR 0161). Its tools read as `mcp__elevenlabs__creative_generate_in_flow`, with the server's own descriptions and schemas.
- The entry is a proxy to the daemon. Each call goes through the plugin host, its rules and its approvals, and leaves through the gateway, which adds the credential (ADR 0104).
- A tool the server marks `readOnlyHint: true` is allowed. Every other tool asks until the person allows it, and the card offers "Allow `<tool>` from now on". The server's annotations still aren't trusted to say what a call does (ADR 0104): they only set the default.

**Silt signs in.** A Remote MCP server may take OAuth instead of a token. Silt runs MCP's authorization flow from the daemon:
1. **Discovery.** The server's 401 names its protected resource metadata, which names its authorization server.
2. **The client.**
   - Silt is one OAuth client for every install, described by a client ID metadata document published on Silt's site.
   - Where the authorization server doesn't take those, Silt registers itself dynamically.
   - Failing both, the person pastes a client ID the service gave them.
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
  2. Silt probes it: for a URL, whether it answers, needs a token or needs signing in.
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
  - It publishes a client ID metadata document on its site, and keeps refresh tokens in the keyring.
  - A service that accepts neither those documents nor dynamic registration needs a client ID from the person.
- **Every call to an MCP server runs through the daemon.** A slow server holds the call, not the daemon's turn: calls run outside the core, as plugin calls do.
- **Local MCP still needs Silt's sandbox,** so a local server can't be added on Windows yet. Remote servers can. Running a local server on Windows is later work.
- **Page connectors' local servers now run in Local MCP's sandbox,** reaching only the hosts they're given. One that relied on reaching more needs its hosts set after the migration.
- **`sandbox-extension` is a manifest's default kind,** so the plugins out there keep working as they are.
