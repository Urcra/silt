# 0198: The desktop app keeps the pages of machines shown lately

- Status: accepted
- Date: 2026-12-13
- Amends: [ADR 0041](0041-the-desktop-app.md) (the window's page), [ADR 0136](0136-every-connected-machines-threads-in-one-list.md) (switching to another machine)
- Builds on: [ADR 0108](0108-machines-over-ssh.md), [ADR 0179](0179-the-browser-on-a-store-shaped-like-real-use.md)

## Context
Switching to another machine reloaded the window. The desktop app found that machine's UI (`silt open --no-browser`, over SSH for a machine there) and navigated its one page to it, so each switch parsed the UI's scripts again, started the app again, asked again for everything a page asks for, and drew the sidebar and the thread again. `web.machines.*` (ADR 0179, #768) measured it on a store shaped like real use: 327 to 607 ms from the click to the other machine's first rows, against 113 ms for a switch between threads on one machine. The UI was found in 10 ms; the rest was the reload.

Two ways out were weighed:
- **One page reaching every machine,** switching within itself. ADR 0041 keeps each page on its own daemon's origin, with no IPC, as it shows peer content (ADR 0016). Reaching other daemons from one page would take cross-origin access to each and their tokens in one page, which is what that rule keeps out.
- **A page per machine,** each on its own origin as before, kept loaded behind the one shown. That's what this record does.

## Decision
**The window holds a page per machine shown lately.** It's a window with child webviews (Tauri 2's `Window::add_child`, behind its `unstable` feature) rather than a single webview window. Each page is built the same way, and held to everything the window's page was held to:
- it stays on its own UI's origin; a link elsewhere opens in the browser;
- it gets no IPC;
- only the page shown may ask the app for anything: to switch, to edit the machines, to hand over files, to change how threads are listed, the theme or the zoom. A kept page's links do nothing but move within it;
- only the page shown may hear the microphone;
- each gets the desktop app's globals (`__siltBackends`, `__siltDesktop`, `__siltThreads`, the backend it shows) when it loads and again whenever it's shown.

**Switching to a machine with a page kept shows that page.** The page shown before is hidden and kept. When a thread or a page was asked for, the window sends the kept page a `silt-open` event with its path. The page follows it in place, as a link in it would, and never loads it again (`useOpenAsked`, which takes only the app's own paths). A machine without a kept page gets a new page, as before.

**What's kept is bounded.** One page is kept besides the one shown; past that, the one shown least lately is closed. Kept in WebKitGTK, the page of a machine holding the store shaped like real use costs about 280 MB: the app and its WebKit processes held 480 MB with one page, 760 to 790 MB with that page kept beside it, and 820 to 870 MB once it held the heaviest thread. On a machine with 8 GB, beside the daemon (`real.memory.heaviest` up to 2 GiB), an agent CLI and an editor, one is what's left to spare, and going back and forth between two machines is what it's for. A kept page whose machine's UI is at another origin now is closed and made again, as after its daemon started on another port. A machine removed or disconnected has its kept page closed. Which page is kept, shown or closed is decided in `pages.rs`, apart from the window, and tested there.

**Where pages can't be kept, the window goes on as it did.** Child webviews are Tauri's `unstable` side. If a page can't be made or shown, the window logs why, closes the other pages, and loads each machine in one page for the rest of the run, as before this record. `SILT_DESKTOP_ONE_PAGE=1` keeps one page from the start, for a platform where kept pages misbehave without failing.

**On Linux, pages shown at once share the window's height,** as WebKitGTK's child webviews are laid out in a box. So the page shown is hidden before another is shown or made.

**`web.machines.warm.*`** measures it in the browser (`web/e2e/machines.spec.ts`). The laptop's page and the desktop's page are kept in one browser context, each where it was last shown, at a thread. A switch brings the other page to the front and sends it `silt-open`, as the window does. Each switch is reported from the click and from the page hearing the path; the first includes the harness's own round trips, 120 to 150 ms, which the window's switch doesn't have.

## Measured
On a cloud session's machine, on a perf build of `m18-perf-2` with this change:

| Switch | Reloaded (before) | Kept page, from the click | Kept page, in the page |
|---|---|---|---|
| to a desktop thread shown before | 447–607 ms | 144–203 ms | 23–25 ms |
| to a desktop thread not drawn yet | 447–607 ms | 396–417 ms | ~260 ms, of it a 157 ms render of the new thread |
| to the desktop's heaviest, its daemon cold | 527–541 ms | 529–609 ms | ~400 ms, of it 273 ms of the daemon reading the family |
| back to the laptop | 363–378 ms | 283–404 ms | |

In the desktop app itself, on Linux under Xvfb, with a machine over SSH stood in for by a second daemon on the same host:
- the first switch to the machine made its page;
- each switch after that showed the kept page, 2 to 33 ms after the switch began;
- a kept page sent to another thread drew it in place.

What's left of a switch to a kept page is the page's own: drawing a thread it hasn't drawn yet, which #680 and its successors take on, and the other daemon's reads.

## Consequences
- Switching back and forth between machines is a switch within a page, once each was shown once.
- One page more stays loaded, each holding its event socket and its queries, and each daemon serves its page as long as it's kept. `web.real.memory.*` and `web.machines.*` hold the tab's memory to account; a kept page of a machine shown long ago isn't closed on a timer yet.
- The desktop crate builds Tauri with its `unstable` feature, for `Window::add_child`, and that has costs:
  - **API churn:** the feature is outside Tauri's semver promise, so a minor release can change or drop it. That shows in the desktop's own build in the gate, and the window can go back to one page by dropping `keep_pages`.
  - **Platforms:** child webviews are built differently on each. WebKitGTK lays them out in a box, which this record works around. WKWebView on macOS and WebView2 on Windows each take them as views of their own. WebView2 deadlocks when a webview is made from a synchronous handler, so pages are made on the window loop's own thread, never in a handler. The platform runs on this record's pull request check the build and tests on both, and a misbehaving platform falls back to one page.
- A first switch to a machine still reloads, as before; shortening the app's first load shortens it, and the cold path.
