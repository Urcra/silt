# 0203: The server tells a hosted page what changed

- Status: accepted
- Date: 2026-12-13
- Builds on: [ADR 0021](0021-browser-event-bus.md), [ADR 0195](0195-a-threads-reads-come-in-one-answer-per-side.md)

## Context
A daemon's page hears what changed over `/api/events` (ADR 0021): it subscribes to the topics it shows (`threads`, `thread:<id>`, `inbox`, `mrs`), and reads again only what an event names. A hosted page had no such socket. `bus.ts` told itself `lagged` every 3 s instead, so everything shown was read again: about 15 requests a tick on a thread's page at rest, some 300 a minute for each open page, against a server that may be a small self-hosted one (#790). A change made on a machine reached a hosted page up to 3 s after the server had it.

## Decision
The server answers `/app/api/events` with the daemon's protocol: the same WebSocket, the same subscription messages, the same events, the same beat. A hosted page opens it as a daemon's page opens `/api/events`, with one code path in `bus.ts`.

- The events are those of the daemon's `BusEvent` that the server can say: `threads`, `thread`, `agent`, `inbox`, `mrs`, `lagged` and `beat`. They're `silt_proto::view::HostedEvent`, and a daemon test holds each to the same JSON as its `BusEvent`, so the page reads one format.
- The server sends them from where it already learns of changes: after a push stores deltas, where it wakes waiting pulls (`thread` for each thread the deltas are in, then `threads` and `mrs`); when a device's report of an agent changes (`agent`, with the state `/live` answers); and when it notes something in a person's inbox (`inbox`, to that person only).
- Each socket hears only what its person may read: a thread's events if `viewer.sees_thread`, through the viewer the server keeps for each person; nothing of a thread they don't see, and no `threads` or `mrs` for one either.
- While the socket is down, as when a server predates it, the page falls back on the 3 s `lagged` poll, and reads everything again once it opens.

## Consequences
- A hosted page at rest asks for nothing but what an event names, and hears a change as soon as the server has it.
- A server holds one broadcast for every open page and filters at each socket, so a busy family costs each listening page a lookup per event, not a read.
- A new event the daemon gains doesn't reach a hosted page until the server can send it too. The test holding the two formats equal names what's shared.
