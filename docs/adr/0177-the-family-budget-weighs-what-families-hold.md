# 0177: The family budget weighs what families hold

- Status: accepted
- Date: 2026-12-12
- Amends: [ADR 0116](0116-memory-that-follows-the-work.md) (what `SILT_FAMILY_BUDGET_MB` counts), [ADR 0117](0117-conversations-open-at-their-end.md) (a log left unread)

## Context
The daemon lets go of the least recently used families once those it holds pass `SILT_FAMILY_BUDGET_MB` (ADR 0116). It counted each family by what the store holds of it: its deltas as stored, compressed, and its snapshot. On a copy of an 8.4 GB store from Windows, the agent's side held 13 families, "217 MB" against a 1 GB budget, while the process held 7 to 8 GB (#638). So the budget almost never let go of anything.

The store's real shape (ADR 0175) showed where the memory went once a long thread was opened (#650):
- a family loaded from its snapshot left the deltas the snapshot covers unread, but held every stored chunk, compressed, until something read them: the store's whole size for the family, held for as long as the family was;
- opening a thread read its history whole from the family's log, which decoded every delta, and the family kept them decoded afterwards: every transcript line, gigabytes for the longest families;
- a page's cut entries were made by copying each entry whole first, a screenshot's base64 twice.

## Decision
**A log left unread holds nothing of the store.** The deltas a snapshot covers are read again from the store when something reads the log, through a connection of their own (`silt_store::DeltaReader`), as files' states are ([ADR 0151](0151-files-states-as-rows-in-the-store.md)), and checked against the last of them as it was loaded. A load reads only the deltas from the snapshot's last on. A log let go of when idle is let go of the same way.

**Reading a history whole doesn't keep the log.** `Family::read_history` reads the log for the read alone when it isn't decoded already. The loader reads a history asked for with a family from the deltas it reads once through the pool, and drops them. The Changes tab's kept stats need only the log's length and its newest deltas, which are known without reading it.

**The budget weighs what each family holds**, as it estimates it (`Family::held_bytes`): 512 bytes for each delta of its log, for its projection, and each delta its log holds decoded, with the text it carries. It's kept as the log is read and grows, so the tick asks nothing of the store. The budget stays 1 GB.

## Consequences
At the `ci` scale on a 4-core cloud machine, two runs before and two after: `real.memory.heaviest` from 591 and 613 MiB to 546 and 556 MiB, `real.open.longest` from 92 and 94 ms to 88 and 91 ms, the rest within their noise. The `full` scale wasn't run there: it needs more memory than the machine has. Its longest family holds 2.55 GB of tool results that a loaded family no longer holds compressed, nor decoded once its thread is opened.
- Reading a log a snapshot left unread reads its deltas from the store again each time it's let go of and read, rather than decoding chunks held. It's read whole only by what needs every delta: search's times, the Changes tab's diff base and a file's history.
- A family whose log is read whole now weighs that, so a daemon holding the longest families lets go of them once they pass the budget. The 512 bytes a delta are an estimate, not measured: the health line's `held_mb` against `resident_mb` says how far off it is.
- A first page still reads the thread's history whole, as an entry's number and the page's total depend on every entry before it. Reading only the last 50 entries needs those counted without reading the entries, or a page that doesn't carry them: left to #650.
- The Changes tab's diff base still reads the log whole to find the thread's last import. Keeping that in the projection changes the snapshot's format.
