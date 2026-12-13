# 0200: The first screen reads as the page is parsed, and a thread's page loads apart

- Status: accepted
- Date: 2026-12-13
- Builds on: [ADR 0026](0026-hosted-mode-and-remote-control.md) (the page a daemon and the server serve), [ADR 0179](0179-the-browser-on-a-store-shaped-like-real-use.md)

## Context
On the real-shaped store, a first load of All threads drew its rows after 363 ms and `/new` showed the sidebar after 301 ms (ci scale, cloud machine). The daemon answered `/api/threads` in 1–20 ms, so nearly all of the time went to the browser (#779):

- **No read started until a first render.** About 50 scripts downloaded and ran, React drew a skeleton, and only then did the queries fetch, in effects. That was about 150 ms after the page started. In the hosted app every read waited that long after the HTML had arrived, then took a round trip.
- **The page drew twice.** First a skeleton, then the sidebar and the list again when the data came, about 90 ms of rendering in one long task.
- **Every page carried a thread's page.** ThreadView, Markdown, the diff and ToolSteps were about 450 KB of the first screen's 1.2 MB of minified scripts. The list and a new thread use none of it.

## Decision
- **`src/early.ts` starts the first screen's reads while the page is parsed.** `vite.config.ts` inlines it into `index.html`, after the `<base>` and the serving mode's meta it reads, because a script of its own would wait for the app's bundle. For a daemon's page it reads the listing, projects, status, workspaces, inbox, merge requests, asks and themes. For the hosted app's page it reads only the four that page shows (listing, projects, inbox, themes). Each read uses the same token and headers as `api.ts`.
- **The app takes each early answer once.** `main.tsx` waits up to 30 ms for those still out, then puts the answers that are in into the queries they fill. So the first render draws the sidebar and the list rather than a skeleton. `request()` takes the rest the first time it asks for the same path, and asks again when an early read was refused, for the error a page shows.
- **What the early answers filled is read again once the event socket listens.** They were read before it did, so a change in between went unheard: on the socket's first open the queries they filled are read again, which the listing's ETag (ADR 0189) answers with `304` when nothing changed. Answers not taken by then are dropped, and read afresh. The hosted app, which polls rather than listening, drops them after 10 s and reads them again at its next poll.
- **A thread's own reads aren't started early.** Its history and what it opens with (ADR 0195) are taken once its page has loaded, which can be after the socket listens. An early answer then would miss what changed meanwhile: an agent's status heard before the page subscribed, such as Auto's refusal awaiting the person, stayed `ready`.
- **Nothing is read early for a one-time code, a read-only link, or a phone on the daemon's network.** A code is exchanged for the token first. A read-only link reads none of these. A phone's page (`lan`) reads with its pairing.
- **A thread's page loads in a chunk of its own.** It's one chunk of everything ThreadView imports that the first screen doesn't, because in Rolldown's default split it was two dozen chunks, six requests at a time over HTTP/1.1. On a thread's URL, `early.ts` preloads it beside the app's scripts. Elsewhere it only fetches it into the cache: compiling it there too cost the first screen 30–40 ms. The app runs it once the first screen is drawn and the page is idle, so the first thread opened doesn't wait for it.
- **A thread's route draws its page at once when the page's code is in, and isn't `React.lazy`.** A lazy component suspends the first time it draws, even when its code is in, and React holds back what it suspended for about 300 ms (its fallback throttle). The first thread opened after a load took 470 ms rather than 160 ms in `perf.spec.ts`. When the code isn't in yet, the route draws nothing until it is.
- **Mounting forces no layout.** The virtualized lists take a row's size and their scrolling element's from `ResizeObserver` reports, which come after the browser's own layout, and start from the window's height. The layout doesn't reset the main column's scroll on the first page. The first date formatter, which loads the locale's data, is built in `early.ts` while the page waits on its scripts.

## Consequences
- The first screen's scripts went from 45 files and 1,213 KB to 26 and 756 KB. `web.real.load.listed` and `load.settled` went down by about 15%, and `sidebar.shown` by about 10–20%. The pull request has the runs.
- The first render is one long task of about 90 ms, the sidebar and the list drawn together. Getting the list under 200 ms needs that render smaller, not the reads earlier.
- A first load reads the first screen's queries twice, once early and once when the socket opens. The second time is mostly `304`s, and as the answers are the same, nothing is drawn again.
- In the hosted app, a thread's page still reads its history after its page's chunk has loaded. Straight after signing in, with the chunk not yet cached, that's a round trip after the chunk's.
- A new read on the first screen is added to `early.ts`, or it starts after the first render as before.
