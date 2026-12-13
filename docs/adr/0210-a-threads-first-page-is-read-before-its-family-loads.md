# 0210: A thread's first page is read before its family loads

- Status: accepted
- Date: 2026-12-13
- Builds on: [ADR 0127](0127-switching-threads-waits-for-nothing-else.md) (the loader reads a waited-for history), [ADR 0116](0116-memory-that-follows-the-work.md) (snapshots, a family loaded with its log unread)

## Context
Opening a long thread whose family isn't held, the page draws its first screen from the last page of the thread's history, and the loader read that history only once it had loaded the whole family (ADR 0127). On the real-shaped store at `full` (ADR 0175), the heaviest family's snapshot is 103 MB, and its load took ~650–750 ms before the first entry could be drawn (#815):

- reading the snapshot's one row: 300–400 ms in the daemon, as both its sides read it at once;
- decoding its tree (60 MB) and its files' index: ~210 ms, ~100 ms since #814;
- decoding the rest of it (the causal graph, threads, turns, the log's ids, marks: 32 MB): ~45 ms;
- reading the thread's history from the stored deltas: ~90 ms.

A history needs only the family's threads and its causal graph, which are all in the snapshot's rest.

## Decision
**The loader reads a history someone waits for before it decodes the family.** For a load that a page's history or turns wait on, it decodes the snapshot's rest alone (`Family::history_reader`), reads the histories from the stored deltas as it would in the family, and hands them to the core at once. The core keeps those read at the length the family's log has here (its digest's), and lets the requests waiting on the family only to read them go on. The tree and files are then decoded as before, the family is held, and what needs it, such as the page's comments and changes, is answered then. A history read early isn't read again.

Only a thread with no fork nor merges is read early, and only when the deltas stored after the snapshot just add to its conversation: anything else, such as a revert, is read with the family as before.

**A snapshot's parts are kept as rows of their own** (`family_snapshot_parts`): its tree, its files' index and its rest, as its encoding has them, cut where silt-log says (`snapshot_cuts`). So the loader reads the rest alone, ~28 ms for the heaviest. Read whole, the parts are joined, so every other reader of a snapshot is unchanged. The encoding and its format don't change.

A snapshot stored whole, as every one was before, is read as before, and taken again in parts like one in an older format, within seconds of its family loading.

## Consequences
Measured in #815's pull request.
- The first screen of a long thread no longer waits for its family's tree and files; the page's other answers still do.
- A family's snapshot is read twice when a history is read early: its rest, then the whole. The rest is read twice over, 32 MB for the heaviest, ~30 ms off the page's path.
- Families already stored are rewritten once, in parts, as they're loaded, as a format change does.
- An older Silt reading a store a newer one wrote finds snapshots with no data and replays those families, as it does a snapshot it can't read.
