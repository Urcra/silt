# 0201: A signed-in daemon rests like one signed out

- Status: accepted
- Date: 2026-12-13
- Amends: [ADR 0009](0009-sync-and-handoff.md) (how a caught-up machine pulls: one long poll per server for all its families, not one each)
- Builds on: [ADR 0169](0169-the-agents-side-never-waits-on-the-files-side.md), [ADR 0180](0180-budgets-for-more-than-one-machine.md)

## Context
A daemon signed in to a server never rested (#780). Signed-in laptops pay this all day, signed in and doing nothing. Two causes:
- **The tick.** `Core::idle()` counted any sign-in as work, so both sides ticked every 300 ms forever, not every 2 s. Each tick walked every family to start pushes and pulls and listed the server, even with nothing to sync.
- **The pulls.** A caught-up family waited for news with a long poll of its own (ADR 0009), answered empty after 20 s and asked again. On the real-shaped store's 594 families that's about 30 empty answers a second. Each answer is an HTTP round trip and a turn on the agent's side.

Machine A of `silt-bench`'s multi-machine scenario, signed in, caught up and left alone for 30 s (`idle.signed_in`), used 2.02 % of a core and its threads were woken 348 times a second (`idle.signed_in.wakeups`). Its agent's side's thread alone was woken about 100 times a second. An unsigned daemon at rest uses 0.07 %.

## Decision
**Being signed in isn't work.** A daemon ticks every 300 ms only while something needs it soon: an agent running, awaited or draining, as before, or sync under way. Sync is under way while a push is in flight, while a server lists more of a family than was pulled, and until each server has been listed or has failed to list once. Otherwise it ticks every 2 s, signed in or not.

**A push starts when a log grows, not at the next tick.** The log hub notes when any family's log grows: a side's commit, or another process's write taken in. The agent's side asks for the pushes due at the end of the turn that saw it. A line written by an agent so reaches the server as soon as it's stored. Before, it waited for the next tick, up to 300 ms.

**A caught-up machine pulls all its families from a server as one long poll** (`POST /v1/pulls`). It sends each family's cursor, for every family that server homes with no pull of it under way, as the pulls each family made alone did. The server answers as soon as any of them has something the caller may read past its cursor, with what each has, or after the wait (20 s) with nothing. The machine takes in what came as any pull's answer, and every family of the batch is pulled again, together. Each family's pull is in flight while the batch is, so a family is never left out of a wait, and a line pushed elsewhere costs the machine one answer, as before.
- **The server reads which families moved from their heads in the store,** in one query, and the wakes pushes already send to pulls. Only a family that moved has its room loaded, to read its deltas past the cursor. A family whose head moved by something the caller may not read is waited on past that head. A family the caller may not read at all is waited on and never answered.
- **A cursor the server can't continue** is answered as a pull's was (`UnknownCursor`): checked when the family moves, or when its head is short of the cursor, as after a purge.
- **A failed batch** (the server restarted, or the network went away) is asked again after a pause, and each family hears the server's generation as a pull did.
- **Catching up** is unchanged: a family the listing says is behind is pulled alone, page by page, at most a few at once (#665). Once caught up, it joins the next batch.

A first version waited for news alone: the server named the families that moved, and the machine pulled them. At rest it cost the same, but a live line took two answers on the machine pulling it, the news, then the pull. Each waited behind whatever that machine's agent's side was doing, so live lines went from 15 ms to 35–300 ms.

This changes the wire format: `PROTOCOL` is 32, and every machine and the server update together.

## Consequences
- Machine A at rest (`ci` scale, perf build, the same machine): 2.02 % of a core and 348 wake-ups a second before; 1.30–1.45 % and about 315 with the tick alone; 0.35–0.37 % and 15 with one pull per server. Its agent's side's thread went from about 2,700 wake-ups in 30 s to 120.
- A live line from A to B (`multi.live`, median of 10): 80–182 ms before, about 15 ms with the tick alone, 18–41 ms with one pull per server. The difference with the tick alone is the batch being asked again after each answer, a few ms on each side, and B's agent's side indexing what it just pulled for search, in turns of 100–250 ms, while the first lines arrive (#799).
- Pushing, catching up and a new machine's listing are unchanged: `multi.push.first`, `multi.push.day`, `multi.catchup`, `multi.new.listed` and `multi.new.synced` are within run-to-run noise.
- At rest, a signed-in daemon ticks every 2 s, waits on one request per server, and is woken by its answer every 20 s.
- A live line arrives sooner: its push starts at its turn's end, and the other machine's batch answers with it.
- Any answer to a batch re-asks for all its families: on a store of 600 families, a request of about 40 KB and a read of 600 heads on the server, for each line another machine pushes.
- The server holds one waiting request per machine and server instead of one per family.
