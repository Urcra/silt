# 0234: On macOS, the sandbox reads only what a run needs, tools keep their caches, and local ports are asked for

- Status: accepted
- Date: 2026-12-20
- Amends: [ADR 0093](0093-silt-sandboxes-the-agents-it-starts.md) (under Seatbelt, reads are restricted for every run rather than only local MCP servers; macOS's own cache folders are writable; and a run's connections to this machine's ports are asked for, one at a time or as a broad grant)
- Builds on: [ADR 0102](0102-agents-ask-for-folders.md), [ADR 0104](0104-one-plugin-model.md), [ADR 0106](0106-silt-s-sandbox-guards-against-an-eager-agent.md)

## Context

Seatbelt, macOS's sandbox, can't give a run a root, a process tree or a network of its own, as bubblewrap does on Linux. ADR 0093 made its profile from the same plan, denying the home folder and Silt's data and allowing back what the plan mounts. Tried on a real Mac, that left three gaps:

- **Reads.** Everything outside home folders was readable: other volumes, `/Users/Shared`, `/private/var`, other projects kept outside the home folder. Asking for a folder (ADR 0102) meant nothing there. Local MCP servers already ran with reads restricted to the system and their mounts (#1047); agents didn't.
- **Caches.** The writable caches were Linux's (`~/.cache` and friends). On macOS Go, pip and others keep theirs in `~/Library/Caches`, inside the denied home folder, so builds failed. And `/tmp` can't be swapped for a private one under Seatbelt, so it's refused.
- **Local servers.** A run may bind on `localhost`, but may connect only to the gateway's port and the ports its workspace hands it. So an agent couldn't reach a test server or dev server it started itself. On Linux it can, as the run has a loopback of its own.

No macOS mechanism gives a process a loopback of its own without root, a Developer ID entitlement or a virtual machine. Other agents' sandboxes on macOS choose all of the loopback, none of it, or a list of ports.

## Decision

**Reads are restricted for every run under Seatbelt**, as for local MCP servers: macOS itself (`/System`), what dyld and `realpath` need of `/`, `/Library`, `/private` and the links into it, Apple's developer tools that `/usr/bin/git` and `cc` hand over to (`/Library/Developer`, Xcode, `xcode_select_link`), what `/bin/sh` runs (`/private/var/select`), the time zone, frameworks installers put in `/Library` (`Frameworks`, `Java`), terminals and the usual devices. Then the plan's mounts as before: the system folders (`/usr`, `/bin`, `/sbin`, `/etc`, `/opt`), the toolchains, `PATH`'s folders, the checkout, granted folders, the agent's homes, scratch. The folders above each mount may be statted, not listed, as tools making a cache or resolving a path stat them.

**Each tool's own cache folder in `~/Library/Caches` is writable**, never the whole of it, where other apps keep theirs: Go's, pip's, Poetry's, pnpm's, Yarn's, Playwright's, Deno's, node-gyp's, CocoaPods' and SwiftPM's, and pnpm's store in `~/Library/pnpm`. **`/tmp` stays refused**: it's shared by everything on the Mac, and `TMPDIR` already points at the run's own folder.

**A run's connections to this machine's ports are asked for.** By default it reaches none but the gateway's and those its workspace hands it.

- The agent asks for a port as it asks for a folder: a request through a plugin, with the port and why, shown on Silt's own approval card, approved once, for a while or always, and limited by workspace rules (`--ask-ports`, like `--ask-folders`). A granted port is added to the run's profile when the agent restarts with it.
- The same request can ask for **local servers, except what was already running**: every port on `localhost`, but for those listening when the run starts (and restarts), the well-known services' ports (databases, search, local models) and Silt's own. A service started after the grant is reachable, and the card says so.
- On Linux the same requests and rules apply: a granted port of this machine is relayed into the run's own network, as handed ports are, and the broad grant needs nothing, as the run's own servers are on its own loopback.

## Consequences

- Toolchains outside the places above can be missed under Seatbelt at first, and need adding as they're found. A grant of a folder makes one readable meanwhile.
- A run that may reach local servers may also reach a service started after its grant, such as a database started later; the card says so, and asking per port avoids it.
- Real isolation of a run's network on macOS needs a virtual machine: an opt-in Linux VM backend is its own issue.
- pnpm keeps its store in the project under Seatbelt, as it can't write up to the home folder to find the global one.
