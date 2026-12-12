# 0185: A session's import is made off the agent's side

- Status: accepted
- Date: 2026-12-12
- Amends: [ADR 0043](0043-history-from-day-one.md) (where an import runs)
- Builds on: [ADR 0127](0127-switching-threads-waits-for-nothing-else.md), [ADR 0169](0169-the-agents-side-never-waits-on-the-files-side.md), [ADR 0173](0173-the-daemons-log-says-where-its-time-goes.md)

## Context
`silt import`, and the web UI's import, brought each session in as one event on the agent's side. That side answers the web UI, `silt` commands and hooks. For the bench's 100 MB Claude Code transcript, imported into the real-shaped store (ADR 0175), the event held the side for 1.9 s (#674). For all of that time every thread list, page and hook waited. A person's history has many such sessions, and a first import of all of it (M23) stalls the UI once per session.

Almost none of that work needs the side. It reads the transcript, parses each record, builds a family that nothing else knows of yet, and stores it.

## Decision
**An import is made on a task of its own, and the agent's side only takes in the result.** The side checks the session isn't recorded, imported or being imported, chooses the thread's and family's ids and its actor, and hands the rest off. The task then:
- finds where the session ran: its repository, project and starting commit (and fetches the commit into the clone a managed checkout came from);
- exports a session of an agent that keeps it in a store, or reads its transcript and side transcripts, building the family's deltas and search rows with the same reader a live capture uses (`sessions::read_line`), turn marks included;
- reads and redacts its side files into blobs;
- stores the family's home, its thread's record and its deltas, in the same batches as before, and a snapshot of the family.

It then hands back the family it built. In one short turn, the side pins the family's workspace, takes the thread and the family as built, records the import, learns the secrets it was redacted of, and says the listing changed.

**A new family is written without holding the log service** (`LogHub::commit_new`). A commit holds the service while its write lasts, so that nothing else is committed between the write and noting where the family ends. Each side's turn starts by taking what was committed, so while a 100 MB session was stored, every turn of both sides waited 60 to 190 ms for the batch being written. A new family's ids are chosen fresh and nothing holds it, so nothing else appends to it meanwhile. Its write holds the service only to mark the family as being written, which no side then takes in from the store, and afterwards to note where it ends. Its deltas are then left for the files' side, as the agent side's commits are.

**A session being imported is remembered,** so asking twice meanwhile doesn't import it twice.

## Consequences
- An import holds the agent's side for a few milliseconds whatever the session's size. Requests, hooks and the web UI's import progress go on meanwhile. The web UI's import of many sessions still takes them one at a time.
- The thread's record and deltas are in the store before the side takes them in. A crash in between leaves a family and thread record without the import's own record, so the session is offered again; the leftover thread is listed after a restart, as a failed import left one before.
- Import is a daemon's request only (`silt import` starts one), so capture without a daemon (ADR 0018) is unchanged.
