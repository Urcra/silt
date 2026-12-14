# 0213: A turn's end is kept in its thread's marks

- Status: accepted
- Date: 2026-12-13
- Builds on: [ADR 0188](0188-a-loaded-family-holds-its-past-as-stored.md) (a loaded family holds its past as stored), [ADR 0208](0208-a-familys-comments-are-kept-with-its-marks.md) (comments kept with the marks)

## Context
A diff of a range of turns runs from where the first turn's prompt was to where the last turn ended. A turn ends at its stop mark, plus any of its agent's deltas recorded after the stop. Finding that filtered the family's whole log, so on a family loaded from its snapshot it decoded every delta and kept them until the family was idle (ADR 0188).
- On the heaviest thread of the real-shaped store at `full`, the first turn diff after each let-go took about 200 ms of the agent's side, then 15 ms for every turn bar, `diff?turn=N` page and `DiffTurns` after it (#852).
- It's part of why one turn bar's stats took the daemon from 325 MB to 554 MB.

Marks already keep a thread's prompts as deltas are applied (#654). They are what diff bases read in place of the log.

## Decision
**A thread's marks keep its stop marks and its agents' deltas, in the log's order.** Each entry is the delta's first id, its last lamport, and whether it's a stop and whether an agent made it. A turn's end is read from them with the same version checks as before: the turn's entries are those after its start and within the next prompt (or the thread's head). The end is the first stop among them, with the agents' entries after it. The order is the log's, as before, so a delta concurrent with the next prompt stays out of the earlier turn as it did.

**Snapshots are taken in format 10, with the turns' ends among the marks.** A snapshot in format 8 or 9 has its marks found again from the store, as one in format 7 does: off the side's turn, the first time something asks. It's then taken again in format 10. The snapshot is a cache of the log, so this is no wire change, and an older daemon reading a format 10 snapshot replays its family.

## Consequences
- A turn's diff never reads the log.
- The marks grow by an entry for each agent's delta, about 32 bytes, the same order as the touches they already keep.
- After an upgrade, each family's first load reads its stored deltas once to find its marks, off the side's turn, then its snapshot is taken again.
