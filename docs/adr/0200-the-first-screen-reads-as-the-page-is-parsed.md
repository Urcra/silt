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
- **`src/early.ts` starts the first screen's reads while the page is parsed.** `vite.config.ts` inlines it into `index.html`, after the `<base>` and the serving mode's meta it reads, because a script of its own would wait for the app's bundle. For a daemon's page it reads the listing, projects, status, workspaces, inbox, merge requests, asks and themes. For the hosted app's page it reads only the four that page shows (listing, projects, inbox, themes). On a thread's page (`t/<id>`) it also reads the history's first page and what the thread opens with (ADR 0195). Each read uses the same token and headers as `api.ts`.
- **The app takes each early answer once.** `main.tsx` waits up to 30 ms for those still out, then puts the answers that are in into the queries they fill. So the first render draws the sidebar and the list rather than a skeleton. `request()` takes the rest the first time it asks for the same path, and asks again when an early read was refused, for the error a page shows. An answer not taken within 10 s is dropped, as out of date.
- **Nothing is read early for a one-time code, a read-only link, or a phone on the daemon's network.** A code is exchanged for the token first. A read-only link reads none of these. A phone's page (`lan`) reads with its pairing.
- **A thread's page loads in a chunk of its own.** It's one chunk of everything ThreadView imports that the first screen doesn't, because in Rolldown's default split it was two dozen chunks, six requests at a time over HTTP/1.1. `early.ts` preloads it on a thread's URL, and the app loads it once the first screen is drawn and the page is idle, so the first thread opened doesn't wait for it.
- **Mounting forces no layout.** The virtualized lists take a row's size and their scrolling element's from `ResizeObserver` reports, which come after the browser's own layout, and start from the window's height. The layout doesn't reset the main column's scroll on the first page. The first date formatter, which loads the locale's data, is built in `early.ts` while the page waits on its scripts.

## Consequences
- `web.real.load.listed` went from 363 to 315 ms, `load.settled` from 388 to 341 ms and `sidebar.shown` from 301 to 233 ms (ci scale, cloud machine, medians of 3). The first screen's scripts went from 45 files and 1,213 KB to 26 and 756 KB.
- The first render is one long task of about 90 ms, the sidebar and the list drawn together. Getting the list under 200 ms needs that render smaller, not the reads earlier.
- The first screen's queries can be read up to the app's boot time earlier than its event socket opens. A change in that window goes unheard until the next event about it, as one in the window between a query's fetch and the socket opening already did.
- Opening a thread right after the page loads, before the idle preload has fetched the thread's page, waits on that chunk. In the hosted app at 50–100 ms a round trip, the first thread opened straight after signing in drew one round trip later. A page the server writes the first screen's data into takes that round trip back.
- A new read on the first screen is added to `early.ts`, or it starts after the first render as before. A test holds the thread page's early read to the page `historyLoad.ts` asks for.
