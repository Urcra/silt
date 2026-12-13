# 0201: A signed-in daemon rests like one signed out

- Status: accepted
- Date: 2026-12-13
- Amends: [ADR 0009](0009-sync-and-handoff.md) (how a caught-up machine waits for news: one wait per server instead of a long poll per family)
- Builds on: [ADR 0169](0169-the-agents-side-never-waits-on-the-files-side.md), [ADR 0180](0180-budgets-for-more-than-one-machine.md)

## Context
A daemon signed in to a server never rested (#780). Signed-in laptops pay this all day, signed in and doing nothing. Two causes:
- **The tick.** `Core::idle()` counted any sign-in as work, so both sides ticked every 300 ms forever, not every 2 s. Each tick walked every family to start pushes and pulls and listed the server, even with nothing to sync.
- **The pulls.** A caught-up family waited for news with a long poll of its own (ADR 0009), answered empty after 20 s and asked again. On the real-shaped store's 594 families that's about 30 empty answers a second. Each answer is an HTTP round trip and a turn on the agent's side.

Machine A of `silt-bench`'s multi-machine scenario, signed in, caught up and left alone for 30 s (`idle.signed_in`), used 2.02 % of a core and its threads were woken 348 times a second (`idle.signed_in.wakeups`). Its agent's side's thread alone was woken about 100 times a second. An unsigned daemon at rest uses 0.07 %.

## Decision
**Being signed in isn't work.** A daemon ticks every 300 ms only while something needs it soon: an agent running, awaited or draining, as before, or sync under way. Sync is under way while a push is in flight, while a server lists more of a family than was pulled, and until each server has been listed or has failed to list once. Otherwise it ticks every 2 s, signed in or not.

**A push starts when a log grows, not at the next tick.** The log hub notes when any family's log grows: a side's commit, or another process's write taken in. The agent's side asks for the pushes due at the end of the turn that saw it. A line written by an agent so reaches the server as soon as it's stored. Before, it waited for the next tick, up to 300 ms.

**A caught-up machine waits for news once per server** (`POST /v1/news`). It names each family its server homes and no pull is under way for, with how far it has seen it. The server answers as soon as any of them holds more than that, naming those with how far each now goes, or after the wait (20 s) with none. The machine pulls the families named at once, and asks again for the rest. A family whose pull is under way is left out of the wait. The wait is asked again, with it included, once the pull is caught up. A server answers from its stored heads, read in one query, and from the wakes pushes already send to pulls. It loads no family's room for it.
- **What a person can't see** of a family still moves its head. A family named whose pull then finds nothing is waited on past the head the server named, so it isn't named again until something more is pushed.
- **A failed wait** (the server restarted, or the network went away) pulls each family it named once, as a restart of their long polls did. Each pull finds the server's generation and pauses on errors as before.
- **Catching up** is unchanged: a family the listing says is behind is pulled page by page, at most a few at once (#665).

This changes the wire format: `PROTOCOL` is 32, and every machine and the server update together.

## Consequences
- At rest, a signed-in daemon ticks every 2 s, waits on one request per server and is woken by the wait's answer every 20 s.
- A live line arrives sooner: its push starts at its turn's end, and the other machine pulls it as soon as its wait is answered.
- A family moving costs one more round trip on the machine pulling it: the wait's answer, then the pull. Locally that's under a millisecond, and a few ms to a hosted server.
- The server holds one waiting request per machine and server instead of one per family. It reads every named family's head once per wait.
