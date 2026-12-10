# 0171: A terminal UI

- Status: accepted
- Date: 2026-12-10
- Amends: [ADR 0021](0021-browser-event-bus.md) (the bus's events also reach clients on the daemon's socket)
- Builds on: [ADR 0006](0006-product-direction.md), [ADR 0098](0098-themes-for-silts-ui.md)

## Context
Silt has two ways to see and drive threads: the web UI, served by the daemon and the server, and the desktop app around it (ADR 0041). Both need a browser engine. People who live in a terminal, or work on a machine over SSH, have only the CLI. It can resume, fork and record, but not show a conversation or answer an agent.

The web UI's state comes from the daemon's `/api`, whose handlers pass `Request`s to the daemon's core. The CLI sends the same `Request`s over the daemon's socket, which only the user's own processes can open. Live updates are the one thing the socket lacks. The web UI gets them from `/api/events`, a WebSocket of `BusEvent`s filtered by topic (ADR 0021).

## Decision
**`silt tui` is a terminal UI for threads and chat.** It lives in a new shell crate, `silt-tui`, on ratatui and crossterm, which also work on Windows' console. `silt` links it, and starts the daemon first as other commands do.

**What it covers first:**
- the threads list, with Needs you and projects;
- a thread's conversation, with the agent's steps folded and its words streaming in;
- the prompt box: send, queue, stop, and write in `$EDITOR`;
- the agent's permission asks;
- new threads and forks.

Review, merge requests, search and hand off come later. The sandbox, plugins, models and settings stay in the web UI.

**Some things open in the browser:**
- **Artifacts, sheets and design frames** open in the web UI (`o`), at their own address. The TUI writes them as OSC 8 hyperlinks.
- **Over SSH** (`SSH_CONNECTION` is set), nothing is opened. The TUI shows the address and the port to forward.
- **Dictation** isn't offered.

**It reaches the daemon on its socket,** like every other command, never through `/api`, so it needs no token.
- Requests are the existing ones (`Threads`, `HistoryRead`, `AcpStart`, `AcpPrompt`, `AcpAnswer`, `Fork`, …), and their answers are the same `silt_proto::view` types the web UI reads.
- **A new `Request::Events { topics }`** turns its connection into a stream: one `BusEvent` per line until either side closes it. The client can send `BusSubscription` lines to change its topics, as on `/api/events`. A connection that falls behind hears `Lagged`, and fetches again.
- On another machine, the TUI runs there over SSH (`ssh host silt tui`), so it needs no remote mode of its own.

**Settings:**
- **Settings shared with the web UI** stay there: agents, workspaces, themes and the rest. `:settings` opens the web UI's settings in the browser.
- **The TUI's own settings** go in `$SILT_HOME/tui.toml`, which the person edits. Like a shell's config, it belongs to the machine and isn't synced.

**Keys are vim's by default, and every key can be changed.**
- **Modes:**
  - **normal** moves and acts;
  - **insert** writes a prompt (`i`, and `esc` to leave);
  - **command** (`:`) runs any action by name, with completion, and doubles as the command palette.
- **Every action has a stable name,** such as `thread.fork`, `steps.fold-all` or `prompt.edit-in-editor`.
- **There are two presets,** `vim` and `plain`, in which keys act without modes.
- **`tui.toml` binds keys on top of the preset:**
  ```toml
  [keys]
  preset = "vim"

  [keys.normal]
  "ctrl+n" = "thread.new"
  "x" = "none"            # unbinds it
  ```
- **A mistake in `tui.toml`** is shown as a banner that names its line, and the preset's key is kept. A broken file never stops the TUI starting.
- **`?` lists every key,** marking those `tui.toml` changed.

**Colours:**
- **Truecolor terminals** (`COLORTERM` is `truecolor` or `24bit`) get the colours of the Silt theme picked for the web UI (ADR 0098), light or dark, as the terminal's background suggests.
- **Other terminals** get their own 16 colours. `colors = "terminal"` chooses those anywhere.

**The crate is a functional core with an imperative shell:**
- **The core** is the app's state, `update`, which turns a key or an answer into the next state and the effects to run, and `draw`. It has no I/O, so its tests drive it with keys and compare screens drawn on ratatui's test backend.
- **The shell** owns the terminal, the socket and the event stream.

## Consequences
- People can follow and answer their agents from any terminal, including over SSH, without a browser.
- The TUI reads the same requests and views as the web UI. When a view changes for the web UI, the TUI sees the change too, and its tests catch what breaks.
- The daemon's socket gains its first long-lived connection. Each TUI holds one, and one bus receiver, like a browser tab.
- Keys are named actions from the start, so the web UI could adopt the same names and `tui.toml`'s bindings later.
- The TUI doesn't show what needs a browser. Artifacts are a key press away, except over SSH, where their port must be forwarded.
