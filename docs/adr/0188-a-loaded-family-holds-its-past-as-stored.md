# 0188: A loaded family holds its past as stored

- Status: accepted
- Date: 2026-12-12
- Amends: [ADR 0116](0116-memory-that-follows-the-work.md) (what a loaded family holds of its files and tree)
- Builds on: [ADR 0117](0117-conversations-open-at-their-end.md), [ADR 0177](0177-the-family-budget-weighs-what-families-hold.md), [ADR 0182](0182-a-ceiling-on-the-daemons-memory.md)

## Context
Once a family is loaded, what the daemon keeps of it should follow what's viewed, not the family's size. ADR 0116 and ADR 0177 left the log unread until something reads it, and a history read whole no longer keeps it, so a transcript's lines and tool results stay in the store unless a request is reading them. What's left grew with everything the family ever did.

Measured with heaptrack on the real-shaped store's `ci` scale (ADR 0175), with a daemon that had opened the four heaviest threads' first pages and the heaviest's Changes tab, 373 MiB live (#689):
- **The file tree's move log, 66 MiB.** The tree keeps every create, move and delete ever applied, each with the placement it made and the one it replaced, two names as strings: about 250 bytes an operation decoded. The heaviest family's tree is 14.8 MB in its snapshot, 48,342 inodes, and about 110 MiB decoded. Only an operation arriving out of stamp order (another machine's concurrent work) walks back through the log, and a view of an earlier version (a fork's thread, a permalink, a comment's file, a diff base) reads it once, front to back.
- **The files' slots, 64 MiB.** Each file has a slot whose state is decoded when first read (ADR 0116), but the slot held room for a decoded state inline, about 420 bytes, decoded or not. Most of a long family's files never are.
- **Capacity grown past the length.** The log read whole was extended by the deltas after the snapshot, which doubled its allocation (83 MiB for 104,000 deltas where 42 MiB were used); the snapshot's fingerprints of the log's deltas grew the same way as they were decoded.
- **Views of earlier versions kept a move log of their own,** copied as they replayed it, though nothing applies to them; a family keeps up to eight.

The rest was the heaviest family's log read whole for the Changes tab's diff base (#654) and kept histories (ADR 0181), each owned elsewhere.

Holding transcript lines as references into the store was the other option considered. It isn't needed for what stays resident: after ADR 0177, lines are held only while a request reads the log.

## Decision
**The tree's move log is held as stored.** Its entries up to the last seal are kept encoded with postcard, back to back, as a snapshot holds them, and those after decoded. An operation in stamp order, which every capture is, only appends. A view of an earlier version (`FileTree::at`) decodes one entry at a time as it replays them. Only an operation arriving out of order, or one at or before the sealed end that might be known, reads the encoded entries: to take back the later ones, the log is decoded whole, until it's sealed again. A snapshot seals the log, and so does the tick that lets go of unused files (ADR 0116), so it stays decoded at most a few minutes after an agent's moves. A snapshot's tree is read without decoding its log (`FileTree::decode`) and written without decoding it (`FileTree::encode`), in the same encoding as before, so the snapshot's format doesn't change.

**A view of an earlier version keeps no move log.** It's read, never applied to.

**A file's slot holds its state boxed,** so a file not decoded costs a pointer.

**What's decoded to a known length is held at that length:** the log read whole, and the snapshot's fingerprints.

**A decoded delta takes 320 bytes, not 416, before its strings** (#698). A comment's target, two anchors, is boxed: it made every operation 208 bytes. A frontier holds one id inline rather than two: most deltas have one parent, and an id is 32 bytes as an actor is a `u128`. Both encode as before. Every read of a log whole holds a quarter less, and decodes faster: the heaviest family's 104,000 deltas at `ci` take 32 MiB and 33 ms where they took 41 MiB and 49 ms. Its strings are 8 MB of that log, so sharing authors' strings wasn't worth changing their types.

## Consequences
Measured on a 4-core, 16 GiB cloud machine, on `main` with #655, #657 and #687 merged (#689):

| | before | after |
|---|---|---|
| `real.memory.heaviest`, `ci` (three starts each, two runs after) | 486, 470, 465 MiB | 354, 354 MiB |
| `real.memory.peak`, `ci` | 777, 741, 759 MiB | 644, 654 MiB |
| `real.memory.heaviest`, `full` | 1.79 GiB | 1.57 GiB |
| live heap once the heaviest thread and its Changes tab were opened, `ci` (heaptrack) | 373 MiB | 231 MiB |
| the same, `full` | 1,888 MiB | 1,322 MiB |

At `full`, the heaviest family's tree, with the snapshot's fingerprints, went from 515 to 278 MiB, and its files from 465 to 300 MiB, most of that the states the Changes tab decoded, which go after 5 minutes unused. The times didn't move beyond their noise: `real.open.heaviest` 150 ms after against 161 to 171 ms, `real.changes.heaviest` 587 to 593 ms against 584 to 655 ms at `ci`. `real.memory.peak` at `full` is search's (#653, #676), 11.11 GiB before and 10.56 GiB after.
- What a loaded family holds of its tree is its current placements and its moves as stored; the placements, an entry per inode ever created, are now most of it.
- An operation that arrives out of order on a long family decodes its move log for a few minutes: that's another machine's concurrent work, and the log is sealed at the next tick.
- Decoding a snapshot still checks every move log entry, so a damaged one is replayed as before.
- `silt-crdt` depends on postcard, as `silt-log` already did; it does no I/O and builds for wasm32.
- What stays is mostly owned elsewhere: the log read whole for the diff base (#654), kept histories (ADR 0181), and memory freed but not handed back (#677).
- With the smaller delta on top (#698), single runs: `real.memory.heaviest` 335 and 335 MiB at `ci` and 1.30 GiB at `full`, `real.memory.peak` 632 and 633 MiB at `ci` and 10.40 GiB at `full`, `real.open.heaviest` 733 ms at `full` against 949 ms.
