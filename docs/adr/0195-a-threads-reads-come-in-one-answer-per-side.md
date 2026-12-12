# 0195: A thread's reads come in one answer per side

- Status: accepted
- Date: 2026-12-12
- Builds on: [ADR 0021](0021-browser-event-bus.md), [ADR 0127](0127-switching-threads-waits-for-nothing-else.md), [ADR 0169](0169-the-agents-side-never-waits-on-the-files-side.md)

## Context
Opening a thread, the page reads what its parts show, each with its own request: the agent's state (`live`), its turns, comments, queue, how far behind its files are, its design system, the plugin calls waiting in it, and the files no checkout here writes, the files waiting to arrive, and what's only on this machine (`unwritten`, `waiting`, `handoff`). Once #682 took out the reads that were sent twice, a switch still sent about 24 requests, 10 of them these (#695).

On the daemon on the same machine, a request costs little more than its answer. The hosted app (`/app/api`), and a daemon reached across a network, pay a round trip for each one, and a browser sends at most six at once to one HTTP/1.1 origin, so the rest queue. A switch there takes as many round trips as its reads divided by six, before anything is drawn from them.

The daemon answers these reads on two sides (ADR 0169). `unwritten`, `waiting` and `handoff` read a checkout and are the files' side's; the rest are the agent's side's. A single answer holding all of them would come only once the slower side had answered, and the files' side can be busy for minutes: the agent's state would wait for a rescan, which ADR 0169 rules out.

## Decision
A thread's page reads these as two bundles, one per side, each answered in one request:

- `GET threads/{id}/opened` holds what the agent's side answers: `live`, `turns`, `comments`, `queue`, `behind`, `design` and `approvals`.
- `GET threads/{id}/opened/files` holds what the files' side answers: `unwritten`, `waiting` and `handoff`.

Both are `silt_proto::view::ThreadOpened`, every part optional. The daemon builds a bundle by asking its side for each part as the separate routes do, all at once, and answers when they have, so a bundle waits for its own side only. A part that fails is left out rather than failing the bundle. The server answers the same two routes with the parts it has: `turns`, `comments` and `behind`, and `waiting` and `handoff`.

The page asks for both as a thread opens, beside its first page of history, and puts each part under the query key its own read uses. A query that asks while a bundle is under way waits for it and takes its part. A part the bundle left out, a read after it, and every read an event causes go to the part's own route, as before: the bundles only answer the first reads of a thread's opening, and the event bus keeps them current after that (ADR 0021).

## Consequences
- A switch sends two requests where it sent ten, so it costs two round trips rather than up to ten over a slow link.
- Neither bundle waits on the other side: the agent's state comes as fast as it did on its own, and the files' parts as fast as the slowest of them.
- The parts' own routes stay, for the reads after the opening, the CLI and anything else that asks for one part.
- A new part a thread's page reads as it opens joins the bundle of the side its request is routed to, so the page's opening doesn't grow a request per part again.
- The whole-thread diff and its stats stay out: they're the Changes tab's, can take far longer than the rest, and would hold the files' bundle up.
