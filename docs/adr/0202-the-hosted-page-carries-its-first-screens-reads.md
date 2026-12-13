# 0202: The hosted page carries its first screen's reads

- Status: accepted
- Date: 2026-12-13
- Builds on: [ADR 0200](0200-the-first-screen-reads-as-the-page-is-parsed.md), [ADR 0026](0026-hosted-mode-and-remote-control.md)

## Context
With ADR 0200, the hosted app's page starts its first screen's reads as it's parsed. Each still costs a round trip after the HTML's, and on a thread's page the page's own chunk costs one too. Over HTTP/1.1 they share six connections. At 100 ms a round trip the sidebar showed after 420 ms, and a thread opened straight after signing in drew after 563 ms.

Unlike a daemon's page, whose token is in the URL's fragment, the hosted page's request carries the session cookie. So the server knows who the page is for when it writes it.

## Decision
- **The server reads the hosted app's first screen as it writes the page, and writes the answers into it.** That's the listing, projects, inbox and themes, and on a thread's page (`t/<id>`) its history's first page. They go in as one JSON object by the path each answers, `<script type="application/json" id="silt-first">`, right after the meta saying the server serves the page and before the inline script of ADR 0200. That script takes them as answers already in, so the first render draws from them with no read.
- **They're read through the app's API itself**, by an internal request with the page's cookie. So they're what the app would read, with the same session, a phone session's limits, and the same refusals. A refused read, or one larger than 16 MiB, is left out, and the app reads it as before.
- **A thread's history is carried, though a daemon's page doesn't read it early (ADR 0200).** It's taken as the thread's page loads, before its event socket (ADR 0203) opens or not at all. Taken before, the thread's subscription reads the thread's queries again as a daemon's page does. Not yet taken when the socket opens, it's dropped with the other early answers, and read afresh.
- **Only reads that answer in milliseconds are carried.** What a thread opens with (ADR 0195) is left to the inline script, because its files' half can take the server half a second (#704), and the whole page would wait on it.
- **A page that carries reads is `no-store`.** `<` in the JSON is written `<`, so nothing in a title ends the element.

## Consequences
- In the hosted bench (ci scale), `load.sidebar` went from 270 / 347 / 420 ms to 242 / 189 / 287 ms at 0 / 50 / 100 ms a round trip, against 281 / 329 / 476 ms before ADR 0200. A thread opened straight after signing in drew after 290 / 285 / 433 ms, against 405 / 349 / 471 ms before.
- The page waits for those reads, 15–30 ms on the server, and grows by their size: about 0.5 MB on the real-shaped store's thread page.
- A new read on the hosted first screen is added to `FIRST_READS` in `app.rs` too, or the inline script asks for it. The thread's history page is carried only while `FIRST_PAGE` matches `historyLoad.ts`'s, as the path it's carried under says.
