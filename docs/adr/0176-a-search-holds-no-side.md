# 0176: A search holds no side

- Status: accepted
- Date: 2026-12-12
- Amends: [ADR 0116](0116-memory-that-follows-the-work.md) (what a family's digest holds), [ADR 0127](0127-switching-threads-waits-for-nothing-else.md) (search across threads read on the core)
- Builds on: [ADR 0169](0169-the-agents-side-never-waits-on-the-files-side.md), [ADR 0175](0175-budgets-on-a-store-shaped-like-real-use.md)

## Context
The real-shaped store's budgets (ADR 0175) found a search for a word most threads have holding the agent's side for 16 to 18 s at the `full` scale of `heavy-desktop.json` (1,168 threads, 1.25 million deltas), and 1.3 s at the `ci` scale. For that time nothing else the agent's side answers was answered: thread pages, agents' events, `silt` commands (#648).

The search was one turn of the core, and it loaded families three ways:
- **Docs' and sheets' text**, which the index doesn't hold as it's the sum of every edit, was looked for in every thread: each thread's history read whole to find its artifacts, which loaded every family.
- **Each hit's time** was looked up in its family's log.
- **Each hit's turn, and whether a compaction came after it,** came from its thread's history, read whole.

The servers' search and the index's query were awaited in the same turn, too.

## Decision
**A search takes no long turn.** It's answered in three steps, only the middle one on the core:
1. Off the core, the servers signed in to and the search index are asked.
2. On the core, a job picks the hits to show, as before: filters, a person's memory ([ADR 0137](0137-agents-memory-follows-the-person.md)), the workspace the daemon is scoped to. Docs' and sheets' hits come from the families' digests.
3. Off the core, the threads the hits are in are read from the store's deltas, as a server reads a family from its log (`history_in`), on blocking threads, two families at a time. Each hit gets its time, its turn and whether a compaction came after it from its thread's timeline, and the reply is sent from there.

**A family's digest holds its threads' docs and sheets** with their text (`ThreadDigest::edited`), taken with the rest of the digest just before the family is let go of. A family without page data has none, which is known without reading any history. A digest taken before this one has no such field: its threads are read in step 3, docs and sheets included, until the family is held and let go of again. The digest's format doesn't change, as taking every digest again on the first start after an update would hold every request meanwhile (ADR 0116).

**Threads read for a search are kept** for the searches after, as typing a query searches again at each word: as of their family's log's length, up to about a million moments of their timelines in all (about 32 MiB), the least recently used let go of first. Their docs' and sheets' text is kept apart and never let go of, as it's small: a thread whose digest predates it is read once, not at every search.

A family a search reads is decoded whole while read, and dropped after: the daemon holds no more families once a search is answered than before it.

**`real.search.threads` measures it** (ADR 0175): the thread list asked 50 ms after the search, while it runs, held to the thread list's limits. It's pending as the other `real.*` budgets are.

## Measured
At the `ci` scale, in a Claude Code cloud session (4 cores), the median of three starts each:

| | `main` | This | This, on a store whose digests predate it |
|---|---|---|---|
| `real.search` | 2.35 s, 2.59 s | 322 ms | 903 ms |
| `real.search.threads` | 2.55 s | 8.2 ms | 7.3 ms |

The other `real.*` budgets measured the same as on `main`, `real.memory` and `real.memory.heaviest` among them.

## Consequences
- A search never holds the agent's side for longer than picking its hits takes.
- Families are no longer held because a search read them, so the memory a search leaves behind is that of the threads it keeps.
- A thread whose family has no clone here (`Held::Raw`) now has its hits placed too, as a server places them.
- A search waits for the families its hits are in to be read: the first search after a start reads them, the next ones read only those that changed.
- A hit's placement is read from the store, so a delta recorded since the read is placed by its time.
