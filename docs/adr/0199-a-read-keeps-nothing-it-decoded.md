# 0199: A read keeps nothing it decoded

- Status: accepted
- Date: 2026-12-13
- Amends: [ADR 0116](0116-memory-that-follows-the-work.md) (when a file's decoded state is kept)
- Builds on: [ADR 0188](0188-a-loaded-family-holds-its-past-as-stored.md), [ADR 0187](0187-freed-memory-goes-back-within-seconds.md)

## Context
An idle daemon on the real-shaped store at `full` (ADR 0175) kept 899 MiB resident 10 s after its last request (`real.memory.settled`, #767), on an 8 GB machine that also runs a browser, an editor and the agent. Heaptrack at that point, with nobody viewing anything, put about 190 MiB of it in the states of the heaviest thread's files: the Changes tab had read every one of its 191,000 files once, to count them.

A file's state is decoded from the store the first time something reads it (ADR 0116), and kept in its slot until the tick that lets go of states unused for 5 minutes. That suits an agent editing a few files, which reads each again and again. It doesn't suit what reads every file once: a diff, a rescan comparing a checkout with the family, a permalink, a comment placed in an old version. Each of those left every state it decoded behind, as much as the family's files take, for minutes after.

The marks a snapshot keeps (#710) were also held at up to twice their length: decoding a list grows it as it goes. For a long family that's one 80-byte entry for each delta that changed a file.

## Decision
**A read decodes a file's state for itself.** Reading a file's content, its text as of a version, its lines, whether it's executable or over the record limit, lends the state to the read when it's decoded already, and otherwise decodes it for that read alone and drops it after (`Files::with`). Only an edit keeps a state decoded, as it changes it; the tick lets it go once it's stored and unused, as before.

**What's decoded to a known length is held at that length**, as ADR 0188 has the log and its fingerprints: the marks too.

**A family's touches are held in 32 bytes each, not 80.** The marks keep, for each delta that changed a file, its ids and the file; two of those are ids whose actor is a 16-byte `u128`. A family has few actors, so each touch names them by their place in a list the marks keep. They're encoded as the touches they stand for, so the snapshot's format doesn't change.

## Consequences
Measured in #767's pull request.
- A file read again and again without being edited, such as one a page shows while its diff is scrolled, is decoded each time it's read. Decoding one state takes microseconds to a few milliseconds for a large text; reading every file of a diff already decoded each once.
- A rescan or a diff no longer leaves the family it read weighing more than before it, so the family budget (ADR 0177) isn't spent on states nobody uses.
