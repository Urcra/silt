# 0194: A rescan loads its family only when the disk differs

- Status: accepted
- Date: 2026-12-12
- Amends: [ADR 0116](0116-memory-that-follows-the-work.md) (what a rescan holds), [ADR 0169](0169-the-agents-side-never-waits-on-the-files-side.md) (what the files' side waits for in a turn)
- Builds on: [ADR 0018](0018-daemon-optional-capture.md), [ADR 0145](0145-budgets-for-large-working-trees.md)

## Context
A daemon starts by rescanning every checkout, and polls rescan the checkouts that can't be watched. Each rescan waited for its checkout's family to load before looking at the disk (`unless_loading`). On the real-shaped store (ADR 0175), that meant the start loaded every checked-out family, the 2.26 GB one among them, which takes 10 to 13 s and several GiB of memory to read (#676). Most of those rescans then found nothing to record.

The files' side's loader takes one family at a time. So a load the side needed in a turn, such as a checkout's last commit without a digest, waited behind whatever rescan load was running (#656). That's the likely cause of #649's 13 s `Tick`.

A whole-checkout rescan needs the family for one thing: files the thread has that neither the disk nor the checkout's entries list, which it looks at again (`candidates`' `thread_paths`). Everything else compares the disk's listing with the bridge's entries, which the files' side always holds.

## Decision
**A rescan, or a watcher's event, on a checkout whose family isn't held first compares the disk with the checkout's entries, without the family (`disk_as_recorded`). Only when that finds something to look at does it wait for the family, and then it does what it always did.**

The disk is as recorded when all of these hold:
- No path named is a file. A watcher's file event is always looked at.
- Every file listed has its entry's size, modification time and mode, and that time is settled. No recorded file is missing.
- No entry was left unread under a record limit that's since been raised (ADR 0146). Whether to read it now is the family's to say.
- For the whole checkout, the thread has no file its entries don't. A family's digest (ADR 0116) now carries, for each thread, a fingerprint of its files' paths (`ThreadDigest::files`). The rescan compares it with a fingerprint of the entries' paths. The digest counts only while the store holds just what it was taken from: the files' side doesn't take in what the other side stores for a family it doesn't hold, so it remembers the position each digest was taken or read at.

The decision is made in `list_changes`, which a daemon's rescans and a hook's capture both go through (ADR 0018). A hook's core has no loader, so its families are never "not held", and its rescans are what they always were. `changed()` makes it early for the files' side: what's not as recorded is done in a turn of its own once the family is loaded (`Event::JobFor`), so the turn that heard of it doesn't wait. `unless_loading` lets a `Changed` event through unless events are already waiting for the family, so their order holds.

Anything unsure counts as "not as recorded": a digest without a fingerprint (taken before this), one older than the store, a mismatch, an unsettled file. The answer "as recorded" is only ever given where a rescan with the family held would find nothing to look at.

The files' side's tick likewise waits for no load. A checkout's commit that can't be checked without its family, and a memory thread to adopt, are each done once the family is loaded.

## Consequences
- A start reads no family to rescan a checkout whose disk is as it was. The families an agent or a page uses are loaded when they're used.
- A digest taken before this has no fingerprint, so a family's first rescan after the update loads it, as before. The digest taken when it's let go of has one.
- A file the thread has but its entries don't list (a write held back, or refused by the write policy) is looked at only when the family is loaded. That's what happens anyway once anything in the checkout changes. A digest whose fingerprint differs from the entries means every rescan of that checkout loads its family, as all of them did before.
- Loading a family never wrote the peer changes it missed while it wasn't held; only deltas taken in while it's held are written to its checkouts. So skipping the load skips no write.
