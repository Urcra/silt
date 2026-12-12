# 0186: A checkout edits unchanged files from its thread's head

- Status: accepted
- Date: 2026-12-12
- Amends: [ADR 0008](0008-local-capture-architecture.md) (which version a checkout's text edits are based on, and which actor makes them)

## Context
ADR 0008 bases every text edit a checkout records on the version its disk last matched for that file, made by an actor derived from the checkout and the file (`file_actor`). That way an edit made on disk while another checkout changed the same file merges with that change instead of overwriting it.

A large change shows the cost (#670). Each file's last-matched version is the thread's head when the file was last recorded. So in a branch switch that rewrites 20,000 files, each edit is concurrent with all the others, and the thread's head grows one id per file. The costs:
- Every later delta on the thread carries the whole head as its parents.
- Each file's kept version is a copy of the head.
- Moving the head past each delta minimized it pairwise, O(k²) for a head k ids wide.

A second branch switch took 185 to 325 s of the files' side, and the agent's side's catch-up grew with it. Making the head's upkeep incremental only removes the last of those costs: wide parents and wide versions still make the next change quadratic.

## Decision
- **A file nothing else changed is edited from the head.** Before recording a text edit, the checkout asks the family whether all of the file's content is in the history of the version the disk last matched (`Family::content_unchanged_since`). For a text file, that means its text events' heads are. For a file still at its base, it means its content's source is. If so, the edit's base text is the file's text now, its parents are the thread's head, and the checkout's own actor makes it, as it does tree operations. The head stays one id wide, the edits of a large change form one run in the causal graph, and each kept version is one id.
- **A file changed concurrently still merges.** If something the disk hasn't seen changed the file, the edit is based on the version the disk last matched and made by `file_actor`, as before.
- **A checkout older than its own edits is still refused.** ADR 0009's recovery of a machine restored from a backup relied on `file_actor`'s chain breaking. That happened when the machine's own later edits came back with a pull and its next edit was based on the older version it kept. Edits from the head are made by the checkout's actor and keep its chain whole. So the bridge now refuses an edit of a file this checkout edited since the version its disk last matched, with the same `BrokenActorChain`, and the family is recovered into a fork as before.
- **A head moves incrementally.** `CausalGraph::advance` moves a head past the newest delta. It walks back once, only from parents not already in the head, and only as far as the oldest id of the head that could be their ancestor. `minimize` is one walk for the whole set rather than one per pair. A test counts the graph lookups advancing a head of 500 and 4,000 concurrent ids takes, and fails if they grow faster than linearly.

The check walks back from the last-matched version only to the file's latest change, which is next to it in the common case. A version kept by an older daemon may still be wide; the first edit of each such file walks it once, and the version kept after that is narrow.

## Consequences
- A branch switch of 20,000 files records in time linear in the files: about 0.2 s of family work per pass in a test of the bridge, where the second pass of 2,000 files took 195 s before.
- On `silt-bench`'s `Churn` scenario (ADR 0178, `ci` scale, a 4-core cloud container), the files' side's longest event during the second checkout went from 294 to 326 s down to 0.9 to 1.2 s, and the UI's longest wait from 294 to 325 s down to about 1 s.
- With recording linear, a large change is recorded 256 files a turn instead of 1,024 (#599). The files' side's longest event while a command moves 9,000 files went from 347 to 393 ms down to 174 to 203 ms.
- Deltas keep the wire format they had. Older daemons and servers take them as they are, and the protocol is unchanged.
- `Bridge::is_own` counts text edits by the checkout's actor as its own, as well as those by `file_actor`.
- A fork's edit and a source's edit to the same file, merged either way, give the same text as before. Tests in `silt-checkout` merge them with the old way of picking parents and the new, and get the same text. One thing can differ: two concurrent inserts at exactly the same place are ordered by their actors, so their order may differ from what `file_actor` would have given. Every replica still orders them alike.
