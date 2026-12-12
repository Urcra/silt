# 0189: An unchanged thread listing isn't built again

- Status: accepted
- Date: 2026-12-12
- Builds on: [ADR 0021](0021-browser-event-bus.md), [ADR 0136](0136-every-connected-machines-threads-in-one-list.md), [ADR 0169](0169-the-agents-side-never-waits-on-the-files-side.md)

## Context
While the desktop app's All machines is picked, it asks every connected machine it doesn't show for `/api/threads` every 3 seconds (ADR 0136). The hosted app asks the server as often. On the real-shaped store each listing cost a daemon about 70 ms of CPU: a turn of its agent's side, 600 summaries built, made into a JSON value, and that value written out again. That was 2.4 % of a core on every other machine, for as long as All machines was picked (`multi.poll`, #668), though almost every listing was the same as the one before.

The daemon already says when its listing may have changed. The web UI fetches the listing again only when a `threads`, `thread`, `agent` or `mrs` event says so (ADR 0021), so what the UI shows is only as current as those events.

## Decision
**The web API keeps the listing it last sent, as JSON, until the daemon announces a change.** Both sides share a version of the listing through the front door. Every announcement that may change it bumps the version (`BusEvent::changes_listing`: `threads`, `thread`, `agent` and `mrs`), whether or not a page listens. A machine polled by the desktop app may have no page open.
- `/api/threads` answers from the kept listing while the version is the one it was built at, without a turn of either side. Otherwise it asks the agent's side, as before, and keeps the answer under the version it read before asking. A change while the listing is being built then makes it stale at once.
- Any request that isn't a view (`Request::is_view`) bumps the version too: a write from a page or `silt` may change the listing without an event, as sharing a thread changes its collaborators, and the page reads the listing again after it. A page's and another machine's reads are views, so they don't.
- A listing is kept at most 60 seconds, so a change that no event tells of still shows within a minute.
- The server listing's owner, collaborators and trash are compared, and a change announced, whenever a listing is kept, not only while a page listens.

**A listing is answered with an `ETag`,** a hash of its JSON, and `Cache-Control: no-cache`. A request whose `If-None-Match` names it is answered `304 Not Modified` with no body. A listing built again but unchanged has the same tag.
- The browser revalidates the listing by itself, so the web UI needs no change.
- The desktop app keeps each machine's tag with its listing and sends it with its next poll.
- The hosted app's `/app/api/threads` is answered the same way. The server still builds it for each request, but sends it only when it changed.

**Pushing changes to the desktop app instead of polling was left for later.** The app speaks plain HTTP to daemons and would need a WebSocket client (ADR 0136). With a kept listing, a poll that finds nothing new costs little.

## Consequences
- An unchanged listing costs a daemon a lock and a comparison, and the network only headers.
- A listing changes at once for whoever asks next when the daemon announces it. A change the daemon doesn't announce shows in the web UI on its next refetch, as before, and in All machines within a minute rather than 3 seconds.
- A new field in the listing that changes without an event must announce `threads`, or it shows late.
