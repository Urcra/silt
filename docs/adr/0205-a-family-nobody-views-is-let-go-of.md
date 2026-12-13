# 0205: A family nobody views is let go of

- Status: accepted
- Date: 2026-12-13
- Amends: [ADR 0116](0116-memory-that-follows-the-work.md) (when an unused family is let go of), [ADR 0117](0117-conversations-open-at-their-end.md) (a family held 30 minutes unused)
- Builds on: [ADR 0169](0169-the-agents-side-never-waits-on-the-files-side.md), [ADR 0177](0177-the-family-budget-weighs-what-families-hold.md), [ADR 0199](0199-a-read-keeps-nothing-it-decoded.md)

## Context
A daemon left alone keeps every family it loaded for 30 minutes after its last use, within a 1 GiB budget on each of its two sides (ADR 0116, ADR 0117, ADR 0169). On the real-shaped store at `full` (ADR 0175), 10 s after its last request, the agent's side held 33 families and the files' side 28, the heaviest on both, none of them viewed in the last 20 s (#781). With a family budget of 64 MB the same daemon settled at 495 MiB resident instead of 999. So about half of what an idle daemon keeps is families nobody looks at, on a machine of 8 GB shared with a browser, an editor and the agent.

"Used" counted anything: a page reading a thread, but also a sync, a digest, a rescan comparing a checkout. Background work kept families held that no person was looking at.

Letting families go fast trades against switching back: reopening the heaviest thread's Changes loads its family, about 0.7 s at `full`. A thread's first page doesn't need its family while its history is kept (ADR 0117, ADR 0181).

## Decision
**A family nobody has viewed for 5 minutes is let go of**, unless something holds it. A side notes a family as viewed when a page's request reads one of its threads (a history page, its Changes or a diff, its comments, a file at a version, a show, and the like: `Request::viewed_thread`), and when it loads it. Each side keeps its own: a thread's Changes view the files' side's copy, its page the agent's.

**Nothing in use is let go of:** not a family a session or an ACP run is in, one with deltas not pushed or a push or pull in flight, or an import (as before, `pinned`), nor one whose checkout the files' side is still recording a large change or a first scan of. And not one something else used in the last minute, so a sync or a rescan on it isn't cut short.

**The 5 minutes** are those after which a family's files and log were let go of already (ADR 0116), so what's left of it is its base, which a view loads again in one read. `SILT_FAMILY_IDLE_S` sets it otherwise, which the real-shaped scenario uses to wait it out.

The 30 minutes unused and the budget still hold as well.

## Consequences
Measured in #781's pull request: `real.memory.rested`, a scenario step that waits out the idle time after the search, and reopening the heaviest thread and its Changes after it, and switching between two threads viewed last.
- Switching between threads viewed in the last few minutes is as before. Coming back to a thread after longer loads its family again, which for the heaviest takes as long as its first open after a start.
- A family loaded only for background work, a digest or a rescan, goes once its idle time has passed since it loaded and a minute since that work last used it.
