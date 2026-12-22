# Trusted caller context for MCP servers

Proposed extension to the configured-server proxy. An external scheduler
needs to tell which assignment originated a tool call, even when two
agents share one MCP client or one conversation spans several assignments.

## Owner configuration

Disclosure defaults to off. The proposed configuration below would let
agents in workspace `ops` disclose their assignment to one server. The
owner provisions the Authorization header through Settings. The example
contains only the header name. Agent proposals cannot grant disclosure.

```json
{
  "name": "scheduler",
  "url": "http://127.0.0.1:49152/mcp",
  "header_secret": ["Authorization"],
  "workspaces": ["ops"],
  "caller_context": { "version": 1, "workspaces": ["ops"] }
}
```

The receiver authenticates the service separately. For local HTTP, bind
to loopback, validate Origin when present, and reject cross-origin
redirects at the client. A stdio receiver needs a controlled launch
path and an authenticated bridge if it crosses accounts. Service
credentials belong outside agent environments, arguments and logs.

Thread selection controls which servers a chat can use. Enabling a server
in one thread must still respect workspace and organization policy. It
does not opt the connector into caller disclosure. When a call waits
for approval, recheck the original thread’s effective server selection
before granting or forwarding it, along with the caller binding. A call
queued before the owner disabled the server must fail while it is off.

## Wire contract

Only an opted-in agent's tools/call carries the following proposed
params._meta entry. The namespace needs upstream agreement.

```json
{
  "name": "add_note",
  "arguments": {"request": "n-4", "body": "Snapshot complete."},
  "_meta": {
    "silt.dev/caller": {
      "version": 1,
      "workspace_id": "ops",
      "thread_id": "t-14",
      "run_id": "r-31",
      "dispatch_id": "d-42"
    }
  }
}
```

The daemon resolves workspace and thread from the authenticated proxy.
It mints a public opaque run ID on agent start. The SDK and MCP expose
the same ID. The secret run credential stays inside the authentication
boundary. A trusted client supplies a fresh dispatch ID before delivery
of each assignment or self-wake. Reminders for one attempt keep its ID.
The JSON-RPC ID correlates the response. A tool's mutation request ID
supports deduplication.

Capture the tuple at ingress, discard caller-supplied values under the
reserved key on every path, and preserve other allowed metadata. Keep
the tuple with the call across approval, queueing and retries. Revalidate
run, dispatch, destination, workspace and tool authorization before
forwarding. A new endpoint under the same connector name needs its own
authorization. Build metadata on the outbound request. Shared clients,
initialization, listings, probes, pages and other servers carry no
inherited caller identity.

The existing proxy authenticates a run. Reusing its credential across
dispatches cannot distinguish a delayed call from a new one. Give each
dispatch a scoped proxy or session and retire it on reassignment. A
provider unable to rotate that capability while preserving conversation
history must fail closed with a typed error on attributed calls. Missing
bindings and unsupported versions must also fail closed. Restarting the
daemon invalidates prior credentials.

The receiver checks the tuple against a live assignment before returning
assignment data. Serialize that check with each mutation. End authority
at handoff. Duplicate mutation requests may return a recorded receipt.
After a scheduler restart, reconcile bindings with the trusted SDK before
accepting calls and hold unverifiable assignments for review.

## Acceptance

Use an isolated daemon, a scripted ACP agent and a recording server.

- Interleave calls from two agents sharing a client over stdio and HTTP.
  Verify every tuple, result and set of tool arguments.
- Supply forged metadata and identity arguments. Only the authenticated
  tuple can authorize a mutation.
- Wake a thread twice. Verify stable thread identity, fresh dispatch
  identity and refusal of delayed calls, including a late approval.
- Restart the agent and daemon. Verify old credentials fail and the new
  public run ID matches the SDK.
- Give two threads in one workspace opposite choices for the same server.
  Only the enabled thread can call it. Disable it in that thread during
  approval and confirm that the receiver gets no call. With disclosure
  off, enabling it again allows ordinary calls without caller metadata.
- Disable disclosure, change workspace, make a page call and probe the
  connector. Check each recorded request for private data.
- Exercise missing service authentication and unsupported versions.
  Verify zero mutations and credential-free logs.
- In the consumer, run note, wake, waiting handoff, same-thread resume
  and completed handoff. Verify one note, one continuation, two dispatch
  IDs and rejection of the old session.
