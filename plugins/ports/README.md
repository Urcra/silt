# Ports

An agent in Silt's sandbox reaches no server on your machine's localhost but those its workspace hands it. With Ports it can ask for more: the database the app uses, or the test and dev servers it starts itself.

## What the agent does
It calls `ports_request` with a port and why, or with `local_servers` for the servers it starts itself, including those on random ports. It should ask before starting servers it will connect to: being restarted with the grant stops what it started.

## What decides
The workspace's port rules answer first (`silt workspace policy <workspace> --ask-ports`). Each names a port, or `local-servers`, and says allowed, asked or never. A port no rule names is asked. An org's rules only tighten yours. Silt never hands over the port its own web UI listens on.

## What you see
A card with the port, or local servers, and the agent's reason, and what it means: whatever listens on a port answers the agent with what it lets anyone on this machine do, so a database that trusts local connections gives it all its data. Grant it for this run, for this thread a while, or always by a rule of yours.

## What local servers are
Every port on localhost but those listening when the agent starts, well-known services' (databases, queues, search, local models, container engines) and Silt's own. A service you start after the agent did is reachable to it, unless it's a well-known one. Where the agent has a localhost of its own, as on Linux, its own servers already answer it, and local servers change nothing there.

## What happens then
Nothing changes in the running sandbox. When the agent's turn ends, Silt starts its sandbox again with the port and resumes the same session, saying what it can now reach. On Linux, a granted port is relayed into the agent's own network; on macOS, the sandbox lets it connect to that port.
