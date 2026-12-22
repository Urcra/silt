# Contributing

How to build Silt, check a change and work on it day to day. How the pieces fit is in [How Silt is built](architecture.md). Silt is AGPL-3.0, apart from the plugin SDK, which is MIT. Never copy code or assets from closed-source products; open-source code may be used under its licence, credited in `NOTICE`.

## What you need
- **Rust**, as `rust-toolchain.toml` pins it, with clippy, rustfmt and the `wasm32-unknown-unknown` and `wasm32-wasip2` targets. rustup installs them on the first build in the checkout.
- **Node and pnpm**, for `web/`: Node 22 or newer (`.nvmrc`), and the pnpm `web/package.json` names (`packageManager`), which `corepack enable pnpm` gives you. pnpm 12 needs corepack 0.34.5 or newer, which the corepack some Node releases come with predates (Node 22.16's is 0.32): `npm install -g corepack@0.34`, or `corepack@latest` on Node 22.22.2 or newer. A pnpm an older corepack fetched stays unable to start, so remove it from corepack's cache (`~/.cache/node/corepack/v1/pnpm/<version>`) to have it fetched again. `scripts/check-pnpm.sh`, which the gate and `just` run first, says which of these it is. The root `package.json` names the same pnpm, as corepack looks where pnpm starts, and `pnpm -C web` starts at the root; the gate checks that the two agree. `web/pnpm-workspace.yaml` takes no package published less than a day ago (`minimumReleaseAge`), so a lockfile resolved anywhere also passes a pnpm that checks the lockfile against that policy.
- **git**, which Silt runs for its own writes.
- **sqlx-cli**, only to add migrations or change queries: `cargo install sqlx-cli --locked`.
- **WebKitGTK 4.1**, only for the desktop app: on Debian and Ubuntu, `libwebkit2gtk-4.1-dev libayatana-appindicator3-dev librsvg2-dev libxdo-dev`. Without it the gate skips `crates/silt-desktop`.
- **Network access on the first build of `crates/silt-voice`**, the speech helper, whose build script downloads the engine's prebuilt library; `SHERPA_ONNX_ARCHIVE_DIR` points it at one downloaded already. The gate builds it on Linux, unless `SILT_SKIP_VOICE=1`. Dictation in the desktop app also needs GStreamer's good plugins at run time.
- **cargo-nextest**, which the gate runs the tests with when it's installed: `cargo install --locked cargo-nextest`. Without it the gate falls back to `cargo test`, which runs the test binaries one after another and takes minutes longer.
- **cargo-deny**, which the gate checks every dependency's licence with against `deny.toml`: `cargo install --locked cargo-deny`. Without it the gate skips that check.
- **python3**, which the end-to-end fixtures use to find free ports and to stand in for Hugging Face.
- **Playwright's Chromium**, for the end-to-end tests: `pnpm -C web exec playwright install chromium`, with `--with-deps` on a bare Debian or Ubuntu. The screen references are taken with it, so another Chromium draws text differently and fails them.
- **bubblewrap and pasta** (`bubblewrap` and `passt` on Debian and Ubuntu), which Silt's sandbox runs agents in and builds others' plugins in ([ADR 0093](adr/0093-silt-sandboxes-the-agents-it-starts.md), [ADR 0104](adr/0104-one-plugin-model.md)). The tests that build a plugin from git fail without them.

### In a Claude Code cloud session
Make the environment's setup script call this repository's, so it stays current, rather than hold a copy of it:

```sh
if [ -d silt ]; then sh silt/scripts/cloud-setup.sh; fi
```

`scripts/cloud-setup.sh` installs everything above: the toolchain, cargo-nextest, cargo-deny, WebKitGTK, bubblewrap and pasta, the speech engine's library, the web dependencies and Playwright's Chromium beside the container's older one. `SILT_SETUP_SQLX=1` adds sqlx-cli. It's safe to run again, so a session that started without it, or on an older copy, runs it once from the checkouts' folder (`sh silt/scripts/cloud-setup.sh`) to catch up.

A cloud container differs from a workstation in two ways the script allows for:
- **Disk.** A session's disk is a fixed allowance, and a full gate's builds outgrow it with full debug info and incremental caches. The script sets `debug = "line-tables-only"` and `incremental = false` in the container's own `~/.cargo/config.toml`, not the repository's. If a build still fails with "No space left on device", or the linker dies with a bus error, delete `target/debug` and `target/perf`, which the gate builds again; anything else under `target/` is small.
- **Proxy.** Outbound HTTPS goes through the container's proxy. Tools that ignore it, or don't trust its certificate, fail to download: the speech engine's build script is one, so the setup script fetches its archive with curl first, into `crates/silt-voice/target/sherpa-onnx-prebuilt`, where the build looks.

A full gate from a clean container takes about half an hour, and a later one with nothing to rebuild about twenty minutes, most of it the tests and the end-to-end run. Run it in the background with its output in a file, `scripts/gate.sh > gate.log 2>&1`, and look at the `gate: [m:ss] <step>` lines to follow it.

## Building
The web UI is embedded in the binary, so build it first:

```sh
pnpm -C web install
pnpm -C web build
cargo build --workspace
```

`target/debug/silt` is then the whole of Silt: CLI, daemon and server. `pnpm -C web build` also builds the WASM replica into `web/src/wasm`, with its JavaScript bindings from `cargo xtask wasm-bindgen`, which links the same wasm-bindgen as `silt-wasm`, so there's no CLI of a matching version to install.

The `justfile` does release builds of both the CLI and the desktop app: `just build`, or `just install` to install `silt` and `silt-desktop` into `~/.cargo/bin` with a launcher entry for the desktop app. `just build-cli`, `just install-desktop` and the like do one of them. `just install` skips the speech helper, with a note, when it can't be built, as offline or where the speech engine has no build; `just install-voice` alone fails instead. In WSL, `just install-wsl` installs the CLI and `silt-voice` there and, with Rust installed on Windows too, `silt.exe`, `silt-desktop.exe` and `silt-voice.exe` with its DLLs into `%LOCALAPPDATA%\Silt`, where the desktop installer puts them: `scripts/install-windows.sh` copies the tree to `%LOCALAPPDATA%\silt-build` and builds it with Windows' cargo. Add `%LOCALAPPDATA%\Silt` to the `PATH` on Windows yourself; nothing registers `silt://` links there now that releases have no installer (ADR 0119).

## The gate
The sandbox's bubblewrap and pasta can go beside `silt` (ADR 0093), as the release workflow puts them in its archives: `scripts/build-sandbox-tools.sh <dir>` builds them statically, from versions pinned by checksum, as `silt-bwrap` and `silt-pasta`, with their licenses. It needs meson, ninja, make and `libcap-dev`. `silt` finds them beside itself, else `SILT_BWRAP` and `SILT_PASTA`, else the system's.

`scripts/gate.sh` decides whether a change is done. CI runs it on every pull request once it's ready for review, so nobody has to run it locally ([ADR 0131](adr/0131-the-gate-runs-on-the-pull-request.md)). It runs the cheap checks first, so most mistakes fail within a minute or two ([ADR 0091](adr/0091-a-faster-gate-and-a-pass-that-stands.md)):
1. `cargo fmt --check`, here and in `crates/silt-voice` and `crates/silt-desktop` where they're built, the web UI's formatting (`pnpm -C web fmt:check`, oxfmt), and its lint (`pnpm -C web lint`, oxlint, where a warning fails), then every Rust dependency's licence against `deny.toml` (`cargo deny check licenses`) in each workspace;
2. the web UI's build, which the binary embeds. It fails on a bundled package under a licence `web/vite.config.ts` doesn't allow, and writes `THIRD-PARTY-NOTICES.txt` beside the UI with every bundled package's licence;
3. `cargo clippy --all-targets -- -D warnings` on the whole workspace, and again for Windows (`x86_64-pc-windows-gnu`) when that target and MinGW are installed;
4. the pure crates built for `wasm32`;
5. the web UI's unit tests, then `cargo build` and the tests, with `cargo nextest` when it's installed and `cargo test` otherwise;
6. `crates/silt-desktop` when WebKitGTK is installed, and `crates/silt-voice` on Linux unless `SILT_SKIP_VOICE=1`: build, clippy and tests;
7. the performance budgets that are enforced, on an optimized build, and the timed Playwright end-to-end tests (`web.thread`, `web.scroll`, `web.change`) alone against that build. Their limits are set for the machines Silt is developed on, with looser ones for a cloud session's and a GitHub Actions runner's, so on another slower one `SILT_BENCH_ENFORCE=0` only reports them; a pass made that way isn't recorded;
8. the remaining Playwright end-to-end tests, two spec files at a time.

Format the web UI with `pnpm -C web fmt`. A commit that only reformats goes in `.git-blame-ignore-revs`, which GitHub's blame skips; `git config blame.ignoreRevsFile .git-blame-ignore-revs` makes `git blame` skip it too.

It names each step as it starts, with the time so far, and ends with how long each took. `scripts/gate.sh --quick` runs only steps 1 to 3, the web UI's unit tests and the tests, in a few minutes, for while you iterate.

Commit however you like, maintainers included: a pull request's CI runs the whole gate, its four parts (`checks`, `tests`, `perf`, `e2e`) on runners of their own (`scripts/gate.sh --part`), forks' pull requests included (ADR 0130). Running it locally first is up to you ([ADR 0131](adr/0131-the-gate-runs-on-the-pull-request.md)). A draft pull request runs no gate, nor `platforms.yml`, however often it's pushed to: open one as a draft while it's in progress, and mark it ready for review to start CI. Converting it back to a draft cancels a running gate. CI runs only on pull requests and on `main`, never on a branch with no pull request. In CI, a failing test is run up to twice more before it fails its part (`NEXTEST_RETRIES=2`), and one that passed on a retry is listed as flaky in nextest's summary: open an issue for it. Only runs on `main` save the Rust caches, and every run on `main` finishes rather than being cancelled by the next merge, since a branch can read only `main`'s caches and anything else saved pushes them out of the repository's 10 GB. Messages are Conventional Commits (`feat:`, `fix:`, `docs:`, `test:`, `refactor:`, `perf:`, `chore:`, `build:`, with an optional scope such as `feat(crdt):`), and say what changed rather than which task it was.

People with write access can have Claude work on an issue or pull request from a comment (`.github/workflows/claude.yml`). It runs in GitHub Actions, and what it writes comes from `claude[bot]`. Notes after the command steer it.

These commands are for human maintainers. Agents, such as Claude Code in a cloud session or any similar tool, never post them, since each one starts another Claude session in GitHub Actions. An agent asked to merge adds the `queue` label to the pull request (see the merge queue below), and cancels a run through the Actions API rather than with `/claude cancel`.
- On a pull request:
  - `/claude fix` merges the base in if it conflicts, makes the changes open reviews and comments ask for, replies and resolves them, and pushes. It never merges.
  - `/claude merge` runs the full gate on the PR merged with its base, fixes conflicts and failures (up to two rounds), waits for CI, and hands the PR to the merge queue. It skips its own first gate when CI already passed the whole gate on the same head, whatever the base was then, and the PR doesn't change `.github/`. It refuses while review threads or change requests are open.
  - `/claude gate` does the same without the merge, and says whether the gate passed.
  - `/claude review` posts a review; `/claude review fix` also fixes what it found.
  - On a pull request from a fork, only `/claude review` and `/claude ask` run, and Claude's token there can read the code and post comments and reviews but not push or merge. The owner can have `/claude review dangerously full` give it the token and tools it has on members' pull requests (ADR 0130).
- On an issue:
  - `/claude fix` opens a pull request that fixes it, with screenshots of any screen it changes, or asks questions when the issue is unclear.
  - `/claude plan` comments a plan: the approach, the files, tests, risks and open questions.
  - `/claude triage` sets labels and a milestone, names likely duplicates, and asks for what the report lacks.
- On either, `/claude ask <question>`, or any question after `/claude`, answers from the code without changing anything, and `/claude cancel` stops that issue's or PR's running jobs.

Claude weighs each comment by its author: the owner first, then members, collaborators and contributors; anyone else's comments only inform it. It never decides to merge: `.github/scripts/claude.sh`, taken from the default branch, queues only a head that passed the gate and CI. The gate there holds the budgets to a runner's own limits, and counts in the status comment the budgets off their dev targets.

Pull requests merge through [Mergify](https://mergify.com)'s merge queue (`.mergify.yml`, [ADR 0227](adr/0227-a-merge-queue-on-mergify.md)), so a merge no longer sends every other pull request back for a gate on the new `main`. A pull request with the `queue` label, or one someone with write access commented `@mergifyio queue` on, joins the queue once all four `Gate (…)` checks passed on it, it isn't a draft, it has no conflicts, and no review threads or change requests are open. Mergify tests up to five queued pull requests at a time on `main` with those ahead of them merged in, as a draft pull request from a `mergify/merge-queue/` branch that `ci.yml` gates; up to three such batches run at once. A batch that passes merges, each pull request with a merge commit of its own. One that fails is split until the pull request that broke it is found; the rest merge, and that one is taken out of the queue, labelled `dequeued`, with Mergify's comment saying why. Fix it, then remove `dequeued` or comment `@mergifyio queue` to queue it again. Pushing to a queued pull request takes it out of the queue. A fork's pull request that changes `.github/` never joins the queue, as its batch would run from a branch of this repository, where workflows can read its secrets; merge it by hand once its changes there are read. `platforms.yml` and groma skip the queue's batches.

macOS and Windows (ADR 0045) are checked on every pull request that isn't a draft by `.github/workflows/platforms.yml`: clippy, the workspace's tests, `silt-cli`'s integration tests and the desktop app on `macos-15` and `windows-2025`, with macOS falling back to `macos-15-intel` when no arm64 runner takes the job within 10 minutes (ADR 0159), and on Windows `scripts/wsl-handoff.sh` between the native `silt` and a WSL 1 distribution's. Its checks are named `... (advisory)`, and `/claude merge` neither waits for nor fails on them until they're made required (ADR 0139). Locally, Windows is checked with the gate's Windows clippy, Wine, the handoff script, and a real Windows machine through `just install-wsl`. `SILT_HANDOFF_LOCAL=1` runs the handoff script on Linux, with both machines here. To check Windows locally, `rustup target add x86_64-pc-windows-gnu` and install MinGW (`apt-get install mingw-w64`); with Wine (`apt-get install wine64`), `CARGO_TARGET_X86_64_PC_WINDOWS_GNU_RUNNER=wine64 cargo test --target x86_64-pc-windows-gnu -p silt-os` runs Windows tests too. Wine lacks some of Windows: symlinks and the pipe's first-instance flag behave differently there. The tests in `crates/silt-cli/tests` drive Rust stand-ins for the agent CLIs (`silt-fake-claude`, `-codex`, `-gemini`, `-copilot`, `-opencode`, in `silt-fake-agent`) and run on Windows too, except those that send Unix signals or need a Unix terminal. `cargo test -p silt-cli` alone needs `cargo build -p silt-fake-agent` first.

[groma](https://github.com/CramBL/groma) labels every pull request, forks' included, and keeps one summary comment on it: `size/*`, a `crate:<name>` for each crate it touches, `docs-only`, `tests-only`, `ci-only` or `tooling-only`, and `needs-tests` when production code changed without tests (`[skip-tests]` in the description, or the `no-tests-needed` label, opts out). `.github/workflows/groma-analyze.yml` reads the diff with a read-only token; `groma-publish.yml` applies the result from `main` with `main`'s `.github/groma.toml`. Neither is part of the gate. `groma dry-run` shows what a branch would get (`cargo binstall groma`, at the version the workflows pin).

The first gate in a fresh clone or worktree builds everything, the `perf` profile included, so it takes a while. Later runs are incremental. The `dev` profile keeps full debug info for the workspace's crates and only line tables for dependencies, and on Linux leaves it in `.dwo` files beside the objects (`-Csplit-debuginfo=unpacked` in `.cargo/config.toml`) rather than copying it into each of the hundred-odd test binaries. gdb and lldb read it there. To step through a dependency with its variables, give it `debug = true` under a `[profile.dev.package.<crate>]` of its own.

## The tests
- **Unit tests** sit next to the code. Pure crates test their logic without I/O; the sync state machines are tested by a simulated network that drops, reorders and rolls back.
- **Integration tests** are in each crate's `tests/`. `crates/silt-cli/tests` drives the real `silt` binary on several pretend machines:
  - **Setup:** `common/mod.rs` gives each machine its own `SILT_HOME` and `CLAUDE_CONFIG_DIR`, with a real server between them.
  - **Agents:** `silt-fake-agent`'s `silt-fake-<agent>` programs stand in for each agent CLI and write that agent's own session format; `common::fake_agent` finds them.
- **`silt-fake-agent`** is a scripted ACP agent. The `FAKE_*` environment variables tell it what to say and edit.
- **End-to-end** (`pnpm -C web exec playwright test --project=e2e`, needs `target/debug/silt`) runs Playwright against real daemons and servers. The screen references draw the mocks ([What the web UI mocks](ui-mocks.md)), so build the UI with `VITE_SILT_MOCKS=on pnpm -C web build` first, as the gate does. On macOS the browser interactions still run, but screenshot comparisons use Linux CI, and the tests that start a virtual desktop or build a plugin in bubblewrap do not run. Each fixture script under `web/e2e` sets up its own temporary `SILT_HOME`s:
  - `fixture.sh`: a thread recorded with `fake-claude.sh`, a fork of it and a merge request;
  - `live-fixture.sh`: a server and two people;
  - `workspaces-fixture.sh`: two servers;
  - `screens-fixture.sh`: the screen references' world, `live-fixture.sh`'s with a fork and a merge request;
  - `busy-fixture.sh`: one machine with one thread with a lot in it;
  - `local-fixture.sh`: a Local only workspace with a local model, and `fake-hub.py` standing in for Hugging Face;
  - `computer-fixture.sh`: a thread recorded with `fake-claude-computer.sh` in a workspace that allows computer use, with its virtual desktop running and `silt-fake-window` on it (needs Xvfb and bubblewrap).
- **CRDT traces.** `scripts/fetch-traces.sh` downloads real editing traces into `target/editing-traces`. Tests that use them skip until they're fetched.
- **Self-hosting.** `scripts/selfhost-walkthrough.sh` follows [Self-hosting](self-hosting.md) word for word on fresh containers.
- **Releases** (ADR 0129). `.github/workflows/release.yml` builds `silt` for Linux (static, x86_64 and aarch64), macOS (aarch64 and x86_64) and Windows (x86_64), and the desktop app as an AppImage, deb and rpm, a dmg for each Mac, and an NSIS installer and MSI. Each night `main` moved, and when run by hand from the Actions tab, it publishes them to the rolling `nightly` prerelease with `SHA256SUMS`, made afresh each time so its date is the night's, moving the `nightly` tag to the commit it built; a macOS or Windows asset that failed is left out, and the notes say so. `release-retry.yml` runs a failed run's failed jobs again, up to three times, as GitHub's macOS runners are often not to be had; publishing runs again with them. Pushing a tag `v*` publishes a stable release, which needs every asset. Builds are on the `nightly` or `stable` channel (`SILT_BUILD_CHANNEL`); a build of a clone is `dev`. Each archive carries `LICENSE`, `NOTICE`, the web UI's notices and `THIRD-PARTY-NOTICES-rust.txt`, which `cargo about generate` writes from `about.toml` and `about.hbs`. Nothing is signed yet.

## Working on it
- **The web UI.** `pnpm -C web dev:daemon` runs Vite with `/api` proxied to the running daemon, and prints the URL to open, so changes to `web/` show without rebuilding `silt`. `SILT` names the binary to ask, and `PORT` the dev server's port.
- **A scratch data dir.** Point `SILT_HOME` at an empty directory to try something without touching your own threads, with a `CLAUDE_CONFIG_DIR` of its own if an agent runs:

  ```sh
  export SILT_HOME=$(mktemp -d) CLAUDE_CONFIG_DIR=$(mktemp -d)
  target/debug/silt claude
  target/debug/silt log
  ```

  Each data dir gets its own daemon. Stop it with `silt daemon stop` before removing the directory. Run a server the same way, with `silt server init --data <dir>` and `silt server run --data <dir>`.
- **Dogfooding.** Install the worktree's build with `just install-cli` (or `just install` for the desktop app too). Both restart the daemon on the new build (`silt daemon restart --if-replaced`), as does the first `silt` command after an install and closing the desktop app. If agents the web UI started are in the middle of a turn, the daemon restarts once they finish; `silt daemon stop` restarts it at once, ending them. Sessions run with `silt claude` and the like carry on through the restart, recorded by their wrappers meanwhile. Only the program the daemon runs does this, so running `target/debug/silt` beside an installed one never swaps it. `packaging/systemd/silt-daemon.service` keeps a daemon running while you're logged in. A build of a clean `main` updates itself from Settings › Updates or `silt update`, through `just update` (ADR 0100); a build of another branch or with local changes has updates off. To try the updater on a debug build, point it at a clone and an older commit: `SILT_BUILD_SOURCE=<clone> SILT_BUILD_COMMIT=<commit> SILT_BUILD_BRANCH=main target/debug/silt update --check`.
- **The desktop app.** `crates/silt-desktop` is its own workspace, so run `cargo` there: `cargo run` opens the window on the daemon of `SILT_HOME`, starting it if none runs. `SILT_BIN` names the `silt` to run, such as `../../target/debug/silt`; otherwise it's the one beside the app, then the `PATH`'s.
- **Logs** ([ADR 0173](adr/0173-the-daemons-log-says-where-its-time-goes.md)). `SILT_LOG` sets the tracing filter, `info` by default, for example `SILT_LOG=silt_daemon=debug`. The daemon writes `logs/daemon.jsonl` in its data dir, a JSON object a line, rotated at 16 MiB with the last four kept as `daemon.1.jsonl` to `daemon.4.jsonl`, and none older than 30 days. Run in a terminal, `silt daemon run` prints the same as text too. In the background, anything it writes outside its log, as an abort's last words, goes to `logs/daemon.stderr.log`, moved aside once it's past 1 MiB as the next daemon starts. An older build's `daemon.log` is removed at the first start. `silt daemon logs` shows its last run as text (`--runs <n>` for more, `--json` as stored, `--path` for its files). `silt daemon logs --report` writes `silt-report-<when>.zip` in the current directory: the last three runs as stored and as text, the end of the stderr log, and the build, OS and store size, with the home directory, the data dir and the user name replaced by `~`, `<data>` and `<user>`. It reads only files, so it works while the daemon is stuck or stopped.
  - Every line has `ts` (UTC), `level`, `target`, `os_thread`, `pid` and `msg`, then its event's own fields; numbers stay numbers. `side` is `agent` or `files` for what one side of the daemon logs (ADR 0169), and `thread` is a Silt thread's id where a line names one.
  - A run starts with `daemon starting` (the build, the store's size, and `stopped_before=false` when the daemon before it was killed or crashed) and ends with `daemon stopped`. Between them, `loaded` times each side's start step by step (`parts`), and `first turn taken; requests are answered` says when pages and commands are answered from (`since_start_ms`).
  - A turn of either side that takes 250 ms or more is `an event held its side`, with its `event` (a request's name, `Changed (130 paths)`, or a job one side or a task had it do, named where it's sent, as `Job (asks: make checkout)`), its `parts`, what its handling noted it worked on (`notes`, as `files=1200` or `deltas_taken_in=300`; call `self.pulse.note` where a request's size matters), the families it waited for to load (`waited_loads`, `waited_load_ms`) and how many events were queued behind it. A side still in one turn after 10 s is `a side is still in one turn`, again at 30 s, a minute, 2 and 5 minutes, then every 5 minutes, with its step and the family the loader is on: a hang shows while it lasts.
  - The loader runs a small lane, for what someone waits for in a small family, and a large lane for the rest (#713). A family's load that waited 100 ms or more in its lane's queue is `a family's load waited in the loader's queue`, with its `lane`, `queued_ms`, its load's `ms`, the family its lane was on when it was queued (`behind`) and whether someone waited for it (`waited`). A load of 2 s or more is `a family took a while to load`, with its `queued_ms` and `lane` too.
  - A request a page or a command sent that's unanswered after 10 s is `a request is still unanswered`, on the same schedule, with its route or the command and how long: a request that never gets an answer still leaves a line. A hook that waited 1 s or more for its answer is `a hook waited for its answer`, a warning past 10 s, when its agent may have given up on it.
  - `health` is each side's minute, logged every minute it was busy (5% of it in turns, a slow turn, or a family waited for) and every 15 minutes otherwise: turns, `busy_pct`, its slowest event, families loaded and let go of, those held against the budget, `counts` of the minute (`watch_events`, `rescans`, `pushes`, `pulls`, `push_failures`, `pull_failures`) and `gauges` of what it keeps track of (`files_behind`, `watched_roots`, `polled_roots`, `rescanned_roots`, `unpushed_deltas`). `process` follows with the resident memory and CPU. Families loaded only to be let go of add `families are loaded and let go of again and again`.
  - `answers` gives each route's count, p50, p95 and max over the minute, the slowest first, every minute one was slow (p95 of 300 ms or an answer of 1 s) and every 15 minutes otherwise. A page's request of 500 ms is `a page's request took a while`, of 2 s `a page's request was slow to answer`: by route, never by path or query.
  - The page tells of itself through `POST /api/client-log`, as `silt_web::page`: how long a thread or the Changes tab took to show (`a view took a while to show` from 500 ms, `a view was slow to show` from 2 s, and into `answers` as `view thread`), errors it didn't catch, and its event socket coming back.
  - Agents, as `silt_daemon::acp::lifecycle`: `probed an agent` (its `outcome` and `ms`, from 2 s or when it offered nothing) and `probed the agents installed` (the round's slowest); for an ACP run, `an agent's process started`, `an agent initialized` and `an agent's session opened` (warnings from 10 s), `an agent's turn ended` (`stop_reason`) and `an agent's process exited` (its `code`, and when it failed the last 2 KB of its stderr, redacted); `an agent couldn't be started`; `an agent waited on the person` for a permission or a question (from 60 s). The gateway's `an upstream request failed` or `was slow` (from 5 s), by host and port only. A local model's server ready, not starting, exiting by itself or stopped, and `a download failed`.
  - Other processes keep logs of their own beside the daemon's, in the same form: `hooks.jsonl`, a hook that took a second or more, that the daemon didn't answer, or that couldn't be recorded; `desktop.jsonl`, the desktop app's start, `silt open`, switching machines, SSH tunnels and WSL. A report takes the end of each.
  - To look into a slow or stuck daemon, start from its warnings and the `loaded`, `first turn taken`, `health` and `answers` lines of the run, then the `parts` and `notes` of its slow turns: the part that took the time names the code that did.
- **Watchers.** Keep checkouts on ext4. Under WSL, `/mnt/<drive>` has no inotify, and Silt falls back to polling there.
- **Mockups before UI work.** A feature that touches the UI starts with artifact mockups of it finished, shared before its code is written. Make one for each new or changed screen and state (empty, loading, error and full), in light and dark, and at phone width where the screen works there. Build them from Silt as it actually looks, not from the Silt or Nous design system alone: use the app's own CSS (`web/src/nous.css`, `web/src/index.css`) and the markup its components render, checked against the running app on a `web/e2e/*fixture.sh` fixture. Put the new parts in the real screen around them (sidebar, breadcrumbs, panels and realistic data), so the mockup shows exactly how the feature will look.
- **Pull requests** follow `.github/pull_request_template.md`. One that changes the UI shows each new or changed screen in its description.
  - Screenshots never go in the pull request's own commits, where they would be merged into `main`.
  - Paste or drag them into the description, and GitHub keeps them with the pull request.
  - Where that can't be done, as for an agent without a browser, commit them to a branch of their own that no pull request merges, such as `screenshots/<topic>` on your fork. Link each by its commit rather than the branch, as `https://raw.githubusercontent.com/<owner>/silt/<commit>/<file>.png`, so later pushes don't change it. Keep that branch: once it's deleted, its commits can be removed and the images with them.

## Generated files
Each one has a test that fails while it's out of date, and the failure says how to write it again.

| File | Comes from | Write it again with |
|---|---|---|
| `web/src/api.generated.ts` | The daemon's and silt-proto's API types, by ts-rs | `UPDATE_API_TYPES=1 cargo test -p silt-daemon api_types` |
| `docs/reference/theme.schema.json` | The theme format's JSON Schema, from silt-theme's tokens and tags | `UPDATE_THEME_SCHEMA=1 cargo test -p silt-theme theme_schema` |
| `docs/reference/cli.md` | `silt`'s clap commands, by `silt reference` | `UPDATE_CLI_REFERENCE=1 cargo test -p silt-cli --test reference` |
| `.sqlx/` | The `query!` macros, checked against the schema | `cargo sqlx prepare --workspace`, see below |

Built rather than kept:
- `web/src/wasm/` comes from `pnpm -C web wasm`.
- `web/dist/` comes from `pnpm -C web build`. When it's missing, `silt-web`'s build script runs that build itself, as `cargo install` needs; `SILT_SKIP_WEB_BUILD=1` builds without the UI.
- `web/demo-dist/` comes from `pnpm -C web demo`, for the landing page.
- `target/site/` comes from `cargo run -p silt-site`, with the changelog's page from `CHANGELOG.md` and `changes/`, and the ADRs' index from each record's header.
- The plugins shipped with Silt (`plugins/`, for `wasm32-wasip2`) are built by `silt-shipped`'s build script, in its own target folder, and embedded in `silt`; `SILT_SKIP_PLUGIN_BUILD=1` builds Silt without them.

## The database and sqlx
`silt-store` (each machine's store) and `silt-server` own their schemas, each in its own `migrations/`.

**Adding a migration.**
- Make it with `sqlx migrate add -r <name>` and apply it with `sqlx migrate run`, from the crate's directory, so its `sqlx.toml` applies. Never write a migration file by hand.
- Each crate reads its own variable, set to an absolute URL: `SILT_STORE_DATABASE_URL` or `SILT_SERVER_DATABASE_URL`. A relative `sqlite://../..` path fails to open:

  ```sh
  export SILT_STORE_DATABASE_URL="sqlite://$(git rev-parse --show-toplevel)/target/dev-silt-store.db?mode=rwc"
  export SILT_SERVER_DATABASE_URL="sqlite://$(git rev-parse --show-toplevel)/target/dev-silt-server.db?mode=rwc"
  ```

**After changing a `query!`.** Run `cargo sqlx prepare --workspace -- --all-targets` from the root (without `--all-targets`, the queries only tests make are dropped from the cache), with both variables set, and `DATABASE_URL` too, which the CLI checks. Commit the `.sqlx/` it writes. Builds use that cache when the variables aren't set.

## Performance budgets
`silt-bench` measures Silt against the budgets of [ADR 0034](adr/0034-performance-budgets.md), on fixtures as big as real use: a 100 MB transcript, a 50,000-file repository, a family of ten forks, and two large working trees. Build it optimized with `cargo build --profile perf -p silt-cli -p silt-bench`.
- `target/perf/silt-bench report` measures every budget, and never fails.
- `target/perf/silt-bench check` measures the enforced ones, and fails naming the budget and what it measured. It also measures and prints the pending ones, which never fail it ([ADR 0145](adr/0145-budgets-for-large-working-trees.md)). The gate runs it.
- The limits are the development machine's, a cloud session's ([ADR 0037](adr/0037-cloud-machine-budgets.md)) or a GitHub Actions runner's ([ADR 0126](adr/0126-budgets-for-a-github-actions-runner.md)), from `SILT_BENCH_MACHINE=dev|cloud|ci`, or else from where it runs. The dev limits stay the targets: elsewhere, a budget over its dev limit prints an `off target:` line without failing, which on a runner is a warning on the job, and the job's summary gets the table.
- `--only <budget>` measures just that budget.
- `--tolerance <percent>` passes a budget over its limit by at most that much, printing a `slower than budget:` line for it. The gate takes it from `SILT_BENCH_TOLERANCE`, so a busy machine can pass a local gate with `SILT_BENCH_TOLERANCE=50` ([ADR 0052](adr/0052-commits-tolerate-a-slower-machine.md)). When it prints those lines, check whether the slowdown is expected.

- `--trees large` measures the large working trees' budgets (`tree.*`) on fixtures as big as the design aims at: a repository of 1,000,000 files and a folder of 64 GiB of sparse files. Their limits are set for the gate's size, so read them as tracking. Today's capture copies what it reads into `blobs/`, so the folder run needs 64 GiB free in `/tmp`, and refuses to start without it.

The fixtures are cached in `target/silt-bench`. The large repository's committed tree is cached; each run clones it into `/tmp` and changes the clone, and the folder of sparse files is written for each run, as that takes no time, and both go when the run ends.

### A store shaped like real use
The `real.*` budgets measure a daemon on a store generated from a profile of someone's real store ([ADR 0175](adr/0175-budgets-on-a-store-shaped-like-real-use.md)): its start until each side answers, switching to a small, a typical and the heaviest thread, their Changes tab, the lists, search, memory and idle CPU.
- `--scale ci` (the default, and the gate's) generates a smaller store with the heaviest family still heavy, about 600 MB in a minute or less; `--scale full` generates the profile as it is, which for `heavy-desktop.json` takes about 11 GB and a few minutes the first time, and the run itself several more.
- `--profile <file>` takes another profile than `crates/silt-bench/profiles/heavy-desktop.json`.
- The store is generated once for each profile, scale and `silt` build into `target/silt-bench`, by a `silt-bench generate` process of its own, then started once and stopped by that build, and copied for each of the three starts measured. A store warmed by another build would measure its first start after an update, so it's generated again, and the one before removed. When a budget is over, the run prints what the daemon's log said of each start.
- `real.memory.peak` is the most the daemon held at any point of a start, with one limit at every scale ([ADR 0182](adr/0182-a-ceiling-on-the-daemons-memory.md)). When the kernel kills the daemon for want of memory, the run says which step it was in and what it held, keeps what that start measured before, and goes on with the next start.
- The `multi.*`, `app.real.*` and `server.*` budgets measure that store moving between machines through a server, and the server holding it ([ADR 0180](adr/0180-budgets-for-more-than-one-machine.md)): handing a thread off to a brand-new, an up-to-date and a day-behind machine, a live line reaching another machine, switching machines, forking and merging, the hosted app, and several machines pulling it at once. Each machine is a data dir of its own in the scenario's scratch dir; `--keep` leaves them, with each daemon's `logs/daemon.jsonl` and the server's log, to look into. Measure one area with `--only`, as `--only multi.new.resume.small`.

#### The `full` scale in a Claude Code cloud session
A cloud session's container has 16 GiB and no swap, and the session's commands share a limit of about 13.35 GiB, page cache included. `full` fits it as long as nothing else runs beside it:
- Check the setup ran ([In a Claude Code cloud session](#in-a-claude-code-cloud-session)), and build with `SILT_SKIP_PLUGIN_BUILD=1 cargo build --profile perf -p silt-cli -p silt-bench`: about 17 minutes from nothing, a few after.
- It needs about 20 GB free the first time: the store is 11 GB in `target/silt-bench`, and each start copies its 7.6 GB data dir into `/tmp`, one at a time. Delete `target/silt-bench/v2/real-shape-full-*` when you're done with it.
- Run it in the background with its output in a file, and don't build or test meanwhile:
  ```sh
  SILT_BENCH_MACHINE=cloud target/perf/silt-bench report --scale full --only real.memory.peak > full.log 2>&1
  ```
  `--only` names any of the `real.*` budgets: the scenario measures them all. It takes about 15 minutes the first time (3 to generate, 2 to warm, 9 for the starts), and 5 to 9 after.
- What to expect, as of [ADR 0182](adr/0182-a-ceiling-on-the-daemons-memory.md): the generator holds about 1 GiB, the warm-up daemon about 6.5 GiB, and each measured daemon peaked at 12 to 13 GiB while searching, where on `main` the kernel killed it (`the daemon exited (signal: 9 (SIGKILL)) while searching`; the budgets measured before still stand). Since [ADR 0191](adr/0191-search-places-hits-from-the-index-and-digests.md) a search reads no family, and the daemon's highest memory there is what it reached before.
- `--keep` leaves the last start's copy in `/tmp`, 7.6 GB more.
- `--daemon-memory 3G` holds each measured daemon to 3 GiB, page cache included, as an 8 GB machine would ([ADR 0182](adr/0182-a-ceiling-on-the-daemons-memory.md)): the run then says which step goes over. As of that record, it's opening the longest thread.

To profile your own store, and share its shape:
```sh
cargo build --profile perf -p silt-bench
target/perf/silt-bench profile ~/.local/share/silt --out crates/silt-bench/profiles/<name>.json
```
It reads the store read-only, so it can run beside a daemon, and writes counts and sizes only: no names, titles, paths, ids or content. Look it over, then measure against it with `--profile crates/silt-bench/profiles/<name>.json --scale full`, and open a pull request with it if it shows a shape the committed profiles don't.

### A busy machine, the CLI and the paths around the UI
On the same store, other scenarios measure what a person hits beside one idle daemon answering one request ([ADR 0178](adr/0178-budgets-for-a-busy-machine-and-the-cli.md)). They need `silt-fake-agent` built beside `silt`: `cargo build --profile perf -p silt-cli -p silt-bench -p silt-fake-agent`.
- `busy.*`: four `silt claude` sessions recording at once through `silt-fake-claude`'s `load` script, while the UI lists threads, opens threads and a live one's Changes: what the UI waits, the hooks as the agent sees them, each side's longest event, the WAL, the store's growth, and the daemon settling and idling after.
- `churn.*`: a person's `git checkout` rewriting 20,000 files of a watched checkout between an agent's turns: the UI's longest wait, settling, and the hooks after.
- `start.cold.*` and `open.*`: the daemon and `silt open --no-browser` with the page cache dropped (whole as root, else the data dir's and `silt`'s pages).
- `cli.*`: `silt log`, `show`, `history`, `diff`, `search`, `claude`, `fork`, `resume` and `import`, with and without a daemon.
- `acp.*`: a thread started and prompted from the web UI with an ACP agent that answers at once.

### The browser on that store
The `web.real.*` budgets measure what a person sees in the browser on the same store ([ADR 0179](adr/0179-the-browser-on-a-store-shaped-like-real-use.md)): the first load and the thread list, switching threads, opening the heaviest and the longest, the Changes tab, search typed key by key, a live turn streaming into an open thread, the other screens, and the heap over a long session. They're reported, never failed:
```sh
cargo build --profile perf -p silt-cli -p silt-bench
SILT="$PWD/target/perf/silt" pnpm -C web exec playwright test --project=real --no-deps
```
`web/e2e/real-fixture.sh` takes a copy of the store from `silt-bench real-store <dir>`, which generates it first when it isn't cached. Each line printed says what was measured against this machine's limit, and the run writes them all to `target/web-real.json`. The gate runs them with `web.hosted.*` and `web.machines.*` after the timed specs; in CI only `main`'s runs do, as pull requests and the merge queue's batches set `SILT_GATE_SKIP_REPORTED=1` rather than wait on what can't fail them.

## The docs
`cargo run -p silt-site` builds this site into `target/site`: the landing page, the guide, self-hosting, the reference, these pages, the changelog and the ADRs' index, as static HTML. Each `##` section of `docs/landing.md` is a section of the landing page; `crates/silt-site/src/landing.rs` says which get a figure. It fails when a page links to a doc that isn't there, a changelog entry is misnamed, or two ADRs have one number.

The landing page also has Silt to try, when `pnpm -C web demo` has built it into `web/demo-dist` first; without it, the page leaves its place out. It's the web UI from `web/src/`, unchanged, on a stand-in for the daemon that runs in the page (`web/demo/`):
- `silt.ts` has a week of work on Silt itself: real commits, whose diffs are in `patches/`, with conversations written around them. `world.ts` has the other projects, and `turns.ts` what the agents do when answered or prompted. All of it is typed by `api.generated.ts`, so a change to the API that the demo doesn't follow fails `tsc`.
- `daemon.ts` answers the API's paths. A path it lacks says so where the UI shows it; built with `--mode development`, it names each in the console.

## Rust style
- `thiserror` in libraries, `exn` in binaries;
- a functional core with an imperative shell, and Sans-I/O protocols;
- newtypes;
- `#[expect]` over `#[allow]`;
- comments only where the code can't say why.

The pure crates must stay free of I/O.

## Where the work is
- **ROADMAP.md** has the direction and the milestones, now and next.
- **GitHub issues** have the work itself, each in its milestone, labelled by kind and area; `blocked` says it waits on something, `good first issue` that it's a good place to start.
- **`docs/adr/`** has the decisions. A significant decision, or reversing one, gets a new ADR, its number claimed on its issue first: `scripts/adr-number.sh claim <issue>` ([how](adr/README.md)).
- **CHANGELOG.md** lists the user-visible changes, and `changes/` the ones not folded into it yet.

When behaviour changes, add an entry to `changes/` rather than editing CHANGELOG.md: one file, `<issue>-<slug>.<kind>.md`, holding the list item (the format is in `changes/README.md`). Neither an entry nor an ADR then edits a file another pull request edits ([ADR 0148](adr/0148-changelog-entries-and-adr-numbers-without-conflicts.md)).
