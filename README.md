# Silt's GitHub Pages

This branch is served by GitHub Pages at `https://urcra.github.io/silt/`. It holds only what Silt needs at a fixed public address.

- `oauth/client.json` is Silt's OAuth client ID metadata document (ADR 0224). Its address is the client ID every install signs in to MCP servers with, so it never moves and is never deleted: sign-ins made with it refresh with it. A later site can publish another document, which new sign-ins then use.
  - It allows only loopback redirects. An authorization server allows any port on a loopback address (RFC 8252), so the daemon's port doesn't need to be listed.
  - It holds no secret: Silt is a public client, and every sign-in uses PKCE.
