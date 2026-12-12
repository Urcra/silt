# 0183: The server holds the rooms in use

- Status: accepted
- Date: 2026-12-12
- Amends: [ADR 0011](0011-history-tools-search-and-web-ui.md) (the index is kept across starts, not rebuilt at each), [ADR 0034](0034-performance-budgets.md) (the hosted thread list reads what the index keeps, as it promised)
- Builds on: [ADR 0009](0009-sync-and-handoff.md), [ADR 0016](0016-untrusted-peer-content.md), [ADR 0116](0116-memory-that-follows-the-work.md)

## Context
The server held every family decoded, in a `Room` each, for as long as it ran. Each start read every delta, replayed each into its room and the search index, then emptied the index's tables and wrote them again. For one real-shaped store at the `ci` scale (595 families, 257,000 deltas, ADR 0180) that is 8 s to start and 926 MiB at rest (#662). The hosted app then copied, for each viewer, every family's readable deltas to answer a thread list or a search, 750 MiB more for three readers, and its first list took 400 ms (#663). Both grow with the store, not with what anyone uses, and a server holds a whole org's stores.

Most of what a start or a list needs is small: each family's `seq` and which threads it holds, what the list shows of each thread, the merge requests, the forks visibility follows. It was worked out from every delta only because nothing kept it.

## Decision
**Rooms are a cache.** A family's room is loaded from the database when first needed (a push, a pull, a page that reads its deltas) and let go of once unused for a while, or sooner, least recently used first, once the rooms held weigh more than a budget: their deltas' stored bytes, and the hosted app's copies of them, against `room_budget_mib` in `server.toml` (256 by default). A room in use is never let go of. Loading one replays only its own deltas, in the order they were stored, so its `seq`s are the ones it had; the generation stays the start's. Reading a large family's rows one by one is most of a load (0.7 s of 1 s for 104,000 deltas), so a family keeps a snapshot of its room's deltas in one row, and a load reads it and the rows stored since. A room with a thousand deltas past its snapshot keeps a new one when it's let go of, after a load that read them, or at the minute's sweep if nobody holds it, never on a push's turn: encoding a large room at every thousandth push made a first push quadratic. A snapshot reaching past what the index holds is ignored, and a purge drops it.

**Each family has a digest, kept in the database beside the search index.** It holds what is answered without the room: the room's `seq`, the threads with deltas in it, what the thread list shows of each (title, agent, messages, edits, last activity, fork, cloud session), its merge requests, forks and comments. A push updates it with the index's rows, in the same transaction, which also records how far the family's stored deltas are indexed. A start reads the digests alone. A family whose index lags its deltas (the server ended between storing a push and indexing it) is indexed past what it holds at that start. With no digests, as at the first start of this version, or any another version wrote, every family is indexed again from its deltas, in the background, with its progress logged: requests are answered meanwhile, and a family someone asks for is indexed as its room loads, under its lock, so none is indexed twice. Until then, its threads are listed without what its digest holds, and search lacks them. The blobs each delta references are a table, not memory. What only reading a thread needs (its history entries, its paths, its transcripts' readers) is held with the room and worked out as it loads.

**A digest answers only for a viewer who may read the whole family**, which is every viewer of a family whose threads they all see. Anyone else's listing view, thread list or merge requests come from the room, since what part of a family someone may read is worked out from its deltas (ADR 0016).

**Viewers share a room's state.** The hosted app reads a family's deltas only to open one of its threads, its merge request or its pages, through one copy per set of readable deltas, held with the room and weighed with it. A search reads the families with docs or sheets, whose text isn't in the index.

**A purge rebuilds only the families it touches**: their deltas, digests and index rows, and the blob references.

## Consequences
- A start reads a few hundred small rows, whatever the store holds, and memory follows the families in use.
- The first read of a family's deltas after a start or after it was let go of replays them: about 0.3 s for the largest at the `ci` scale. A page of a thread's own history doesn't: the index keeps each thread's history entries as rows (`history_entries`), with whether each opens a turn, has news of a task or was rewound, so a page is a few lookups (#704). Each row notes the thread's history version it was added or rewound at, so a page carries that version and one asked for since an earlier one starts where the history changed, as the daemon's pages do. A fork's or a thread that pulled's history, which reaches into other threads, still reads the room. The history graph's events are rows too (`graph_events`), so a page of the graph is one query over the threads the reader sees (#705).
- The digest is a second place the log is projected to. Changing what it holds bumps its version, which re-indexes every family once, in the background, after the next start.
- A viewer who sees only part of a family still costs its room, as before.
