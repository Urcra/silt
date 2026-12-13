# 0209: A family read whole keeps its view

- Status: accepted
- Date: 2026-12-13
- Amends: [ADR 0010](0010-forks-pulls-and-merge-requests.md) (the listing's fingerprint of what a reader sees)
- Builds on: [ADR 0183](0183-the-server-holds-the-rooms-in-use.md)

## Context
ADR 0010 gives each family in the listing a fingerprint, its view, of the threads a reader sees and the hidden deltas shared with them. A pull skips what its reader may not read, so when the view changes, the client reads the family again from the start: what it skipped may be readable now.

The view hashed the visible threads, so any thread joining a family changed it, even for a reader who sees every thread and so skipped nothing. A fork does that, and a machine makes one by itself when it finds the thread it worked on offline taken by another (`continuing here in a fork`). Every machine following the family then pulled all of it again, 106,378 deltas for the heaviest at the `ci` scale (ADR 0180): about 1.2 s before a resume of it, and as long again on every other machine. Since a listing waits for a new thread (ADR 0207), every machine hears a fork at once, and some runs measured `multi.fork` at about 3 s for it (#766).

## Decision
**A reader who may read every delta of a family has one view, whatever its threads.** It's a constant, hashed under its own key, so it never equals the view of a reader who sees part of it, even one who sees none of it. The listing gives it from the family's digest, and from the room when the reader reads every delta there too.

**A reader who sees part of a family keeps the view of ADR 0010:** the threads they see and the shared deltas. Anything that changes which deltas they may read changes it, as before. Coming to read all of the family changes it, from theirs to the constant, and so does losing a thread of it.

## Consequences
- A fork, or any thread added to a family, no longer has the machines that read all of it read it again. At the `ci` scale, three runs each: `multi.resume.behind.heaviest` 1.53/1.15/1.29 s → 0.73/1.09/0.49 s, `multi.catchup` 4.11/3.99/3.78 s → 3.10/3.36/2.65 s, and the rest, `multi.fork` among them (0.66–0.79 s either way in these runs), within noise.
- Once a server runs this, every view a machine holds for a family it reads whole differs from the server's once, so each machine reads each family again once: deltas it holds are taken in as duplicates. That costs what a server restart already does, as each start is a new generation that clients sync again from (ADR 0009): 23.8 s for a machine holding the `ci` store, against 23.2–23.5 s after a restart, with `silt log` answering in 29 ms (95 ms at most) meanwhile.
- A reader who sees part of a family still reads it again when a thread joins it, as a thread they see is part of their view.
