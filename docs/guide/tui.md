# The terminal UI

`silt tui` brings your threads and agent conversations into the terminal. It talks to the same local daemon as the web UI, so threads, live streaming, and permission asks stay in sync across both.

## Starting the TUI

Run:

```sh
silt tui
```

`silt tui` starts the local daemon if it isn't running, connects over its control socket, and opens the threads list.

The threads list shows **Needs you** (threads waiting on a permission ask or reply), **All threads**, and each project on the left. On terminals narrower than 80 columns, press `tab` to switch between the projects list and the threads list.

## Moving around and chatting

Keys follow vim conventions by default. Press `?` (or `f1`) on any screen to see every action, its keys, and any bindings changed in your config.

- **Threads list:** `j`/`k` (or arrow keys) move, `gg`/`G` jump to the top or bottom, `/` filters by title or agent, `tab` moves between projects and threads, `enter` opens a thread, `ctrl+n` starts a new thread, and `F` forks the selected thread.
- **Conversation:** `j`/`k` scroll, `{`/`}` move between turns, `za` folds or unfolds a turn's tool steps (`zM`/`zR` fold or unfold all), `i` or `a` enters Insert mode to write a prompt, `esc` returns to Normal mode, and `esc` in Normal mode goes back to the threads list.
- **Prompting:** `enter` sends the prompt, `alt+enter` or `ctrl+j` inserts a newline, `ctrl+g` opens the draft in `$VISUAL` or `$EDITOR`, and `ctrl+c` stops a running turn.
- **Permission asks:** when an agent asks for permission, press `1`–`9` to choose an option, `tab` to jump to the next waiting ask, or `esc` to dismiss it and keep reading (it stays in **Needs you**; press `tab` to bring it back).

## Command line

Press `:` to open the command palette. Start typing an action name (such as `:fold` or `:settings`) to filter the list, press `tab` or arrow keys to choose an action, and press `enter` to run it. Shorthand aliases `:q`, `:keys`, `:help`, and `:settings` work too.

## Artifacts and settings in the browser

Rich artifacts (HTML pages, charts, sheets, docs, and whiteboards) open in the local web UI rather than rendering inside the terminal.

- **Open an artifact:** press `o` in Normal mode (or `alt+o` in the `plain` preset) to open the current turn's or latest visible artifact in your browser.
- **Artifacts side panel:** when a thread has artifacts, wide terminals list them on the right. Press `tab` to move focus to the Artifacts panel, `j`/`k` to pick an artifact, `enter` or `o` to open it, and `esc` to return to the conversation.
- **Clickable links:** artifact titles are emitted as OSC 8 terminal hyperlinks, so terminals that support them let you click a title directly.
- **Settings:** run `:settings` to open Silt's web UI settings page in your browser.

### Over SSH

When `SSH_CONNECTION` is set, `silt tui` doesn't try to launch a browser on the remote machine. Instead, opening an artifact or running `:settings` shows the local web UI address alongside the port-forwarding command:

```sh
ssh -L <port>:127.0.0.1:<port> <host>
```

Run that command from your local machine, then open the displayed link in your local browser.

## Configuration (`tui.toml`)

Customize keys and colors in `$SILT_HOME/tui.toml` (by default `~/.local/share/silt/tui.toml`).

```toml
# Pick the starting keymap: "vim" (default) or "plain" (modeless).
keys = "vim"

# Colors: "theme" follows Silt's active theme on truecolor terminals;
# "terminal" uses your terminal's ANSI palette.
colors = "theme"

[keys.normal]
"ctrl+j" = "list.down"
"q" = "none" # unbind a key

[keys.insert]
"ctrl+s" = "prompt.send"
```

You can also write `preset = "plain"` inside a `[keys]` table instead of top-level `keys = "plain"`. In the `plain` preset, opening a thread puts focus straight into the prompt composer with no Normal/Insert mode switch.

If `tui.toml` has an unknown key or action, `silt tui` still starts, applies the valid lines, and shows a dismissible banner naming each problem line. Press `?` to see every available action name; changed or unbound actions are marked with `•`.
