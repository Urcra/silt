# 0187: Freed memory goes back within seconds

- Status: accepted
- Date: 2026-12-12
- Amends: [ADR 0116](0116-memory-that-follows-the-work.md) (memory freed is handed back after any large free, not only after an unload)
- Builds on: [ADR 0045](0045-windows-natively-and-in-wsl.md) (platform code in `silt-os`), [ADR 0175](0175-budgets-on-a-store-shaped-like-real-use.md), ADR 0182 (#687)

## Context
On the `heavy-desktop.json` store at `full` scale, a daemon held 7.26 GB resident with 1.15 GiB of heap in use, 20 s after a search (#677). Every later peak started from the last one's height, so a search after the heaviest thread's Changes tab peaked at 12.7 GiB and was killed in a 16 GiB container. Four recorded sessions left 250 to 300 MiB more resident once they ended, and the daemon idle (#673).

glibc keeps what a process frees in its arenas. ADR 0116 handed it back with `malloc_trim`, but only when a family was let go of and once every 5 minutes. A request whose memory is temporary (a whole history read, a search's reads, a diff's texts) frees gigabytes that no unload follows. And glibc's mmap threshold is dynamic: each time a large block mapped on its own is freed, it rises to that block's size, up to 32 MiB. After a daemon's first large buffers, the next ones come from the arenas, and stay there once freed.

The other systems Silt ships for give freed memory back on their own, mostly: musl's allocator, which the Linux release builds use, unmaps what it frees; macOS's and Windows' heaps release large free blocks.

## Options weighed
Measured on the real-shaped store at `ci` scale (ADR 0175), cloud container, perf build, with `busy.retained` (ADR 0178, #678) and a new `real.memory.settled`:

| | busy: before → peak → settled | `real.memory` | `.heaviest` | `.peak` | `.settled` |
|---|---|---|---|---|---|
| glibc, as it was | 447 → 751 → 751 MiB | 77–92 MiB | 492–501 MiB | 653–680 MiB | 651–680 MiB |
| mimalloc 3.3 (`mimalloc` 0.1.52) | 576 → 954 → 836 MiB | 174 MiB | 597 MiB | 668 MiB | 492 MiB |
| mimalloc, `purge_delay=0` | 497 → 838 → 769 MiB | 145 MiB | 422 MiB | 608 MiB | 463 MiB |
| glibc, trimmed when freed, mmap threshold 1 MiB | 367 → 585 → 581 MiB | 73–75 MiB | 404 MiB | 563 MiB | 394–397 MiB |
| the same, `M_ARENA_MAX=4` | 373 → 562 → 559 MiB | 70 MiB | 390 MiB | 482 MiB | 330 MiB |

Each `real.*` row is the median of a scenario's three starts, two runs where a range is given; each busy row is one run of three alike.

- **A purging allocator** (mimalloc, or jemalloc with background purge) hands memory back without being asked, on every OS. mimalloc did return what a search freed, but held more than glibc everywhere else: its per-thread pages stay partly used across the daemon's many threads. jemalloc doesn't build for `*-pc-windows-msvc`. Either is a C library more in every build.
- **`M_ARENA_MAX=4`** cut the peak by 80 MiB more, and opening the heaviest thread took 40% longer (377 against 270 ms), its Changes tab 15%: its loads run on several threads, which then share four arenas.
- **The mmap threshold.** Fixed, it caps how large a buffer the arenas take, which fragments them less; mapping each buffer afresh costs page faults. Measured with #715's search (two runs each, trimmed as below):

  | threshold | `real.search` | `.peak` | `.settled` |
  |---|---|---|---|
  | glibc, as it was (no trim) | 425–456 ms | 577–591 MiB | 577–591 MiB |
  | glibc's own, raised as it goes | 389–416 ms | 580–605 MiB | 438 MiB |
  | 1 MiB | 530–666 ms | 479–484 MiB | 337 MiB |
  | 4 MiB | 463–502 ms | 494–501 MiB | 337 MiB |
  | 16 MiB | 421–488 ms | 502–504 MiB | 337 MiB |

  16 MiB keeps nearly all of what 1 MiB saves, at a search's usual speed.
- **Trimming after large temporary reads** at each site needs every reader to know what it read and to call a trim; one forgotten site and the memory stays. Trimming on what the allocator says it holds free covers them all.

## Decision
**Silt keeps the system allocators,** and on glibc hands what it frees back within seconds (`silt_os::memory`):
- **At start, the mmap threshold is fixed at 16 MiB** (`silt_os::memory::configure`, from `silt`'s `main`). A block from 16 MiB on is mapped on its own and unmapped as it's freed, and glibc no longer raises the threshold to 32 MiB.
- **Every second, the daemon looks at its resident memory** (`/proc/self/statm`), from each side's tick (`keep_memory`), and the server from a thread of its own. Once it's 64 MiB more than its least since the last trim, and moved by at most 4 MiB since the look before, a `malloc_trim` runs on a thread of its own. What the trim couldn't hand back, being in use, is the least the next one is measured from, so memory in use doesn't set off trim after trim. Waiting for it to stop moving keeps trims, which lock each arena as they walk it, out of a request still at work.
  - Watching what the arenas hold free (`mallinfo2`) instead walks every free chunk of every arena under its lock: once a second on the `full` store's heap that was 3.6% of a core with nothing to do. And a trim leaves what it handed back counted as free, so a first version that trimmed whenever 64 MiB were free trimmed at every tick (3.25%).
- **When a lot is let go of at once** (a family unloaded, and every 5 minutes, as before), `return_freed_memory` also asks macOS's zones (`malloc_zone_pressure_relief`) and Windows' process heap (`HeapCompact`) to give back what they hold free. musl needs nothing.

## Results
On the `heavy-desktop.json` store at `full` scale, cloud container (16 GiB, 4 cores), perf build, `main` with #652, #655, #678, #687 and #715 (search reads no family), one run each, nothing else running:

| | glibc, as it was | this decision |
|---|---|---|
| `real.memory` (started, both sides answered) | 182 MiB | 153 MiB |
| `real.memory.heaviest` (just after the heaviest thread's Changes tab) | 4.17 GiB | 3.40 GiB |
| `real.memory.peak` (the most, search included) | 4.31 GiB | 4.14 GiB |
| `real.memory.settled` (10 s after the search) | 4.17 GiB | 1.40 GiB |
| `real.search` | 385 ms | 323 ms |
| `real.open.heaviest` | 1.15 s | 1.47 s |
| `real.changes.heaviest` | 23.9 s | 25.1 s |
| `real.idle` | 0.14% | 0.12% |

At `ci`, two runs each: `.peak` 577–598 against 490–492 MiB, `.settled` 577–598 against 327–328 MiB, `real.search` 425–530 against 485–526 ms.

The peak is the heaviest thread's Changes tab's own now; what it frees goes back once it's done, so the search after it no longer starts from its height. Before #715, when a search read every family, the peak fell from 7.32 to 4.71 GiB and settled from 5.18 to 1.41 GiB (the first version: threshold 1 MiB, trimmed on `mallinfo2`).

With the first version, four recorded sessions (`busy.retained`) leave 213 to 218 MiB more resident than before they began, against 292 to 309 MiB: what's left is in use, not freed and kept (settled is within 4 MiB of the peak), and is #673's.

## Consequences
- A daemon's resident memory follows what it holds within a couple of seconds of a request ending, so one large request's peak no longer adds to the next.
- `real.memory.settled` (the daemon's resident memory 10 s after the search) holds it, pending like the other `real.*` budgets.
- What the daemon holds in use is unchanged: the loaded families, the kept histories and the rest. Taking fewer gigabytes in the first place is #676's.
- macOS and Windows weren't measured here. If they hold freed memory as glibc did, `release_freed` gets their own measure of it (`malloc_zone_statistics`, `HeapSummary`) and the same rule.
- `silt server` has no tick of its own: `silt_os::memory::release_freed_every` looks once a second on a thread of its own, from `silt server run`, so what a request or a room let go of goes back too.
