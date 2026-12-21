# Install and update

Silt is one binary, `silt`: the CLI, the daemon on each machine, and the server. The desktop app shows its workspace in a window. Install both on each computer you work on, and `silt` alone on a server or a machine you reach over SSH.

## The desktop app
There's no stable release yet. The [nightly release](https://github.com/Urcra/silt/releases/tag/nightly) has `main` built each night: the desktop app as an AppImage, deb or rpm on Linux, a dmg for each kind of Mac, and an installer or MSI on Windows, each carrying the `silt` it was built with. It also has `silt` alone for each platform, with `SHA256SUMS`. Nothing in it is signed by a known developer yet, so macOS and Windows warn the first time. [The desktop app](desktop.md) covers what it does.

On a Mac, open the dmg and drag Silt to Applications before opening it. The first time, macOS says Silt "can't be opened because Apple cannot check it for malicious software": choose OK, then open System Settings › Privacy & Security, where it says Silt was blocked, and choose **Open Anyway**. `silt` from its archive is blocked the same way the first time it runs, and allowed the same way, or with `xattr -d com.apple.quarantine silt`.

## With Cargo
Cargo builds `silt` everywhere Rust does, and updates the same way:

```sh
cargo install --locked --git https://github.com/Urcra/silt silt-cli
```

That builds the web UI and the plugins Silt ships too, so it needs Rust 1.99 or newer with the `wasm32-unknown-unknown` and `wasm32-wasip2` targets (`rustup target add wasm32-unknown-unknown wasm32-wasip2`), and Node.js 22 or newer with pnpm (`corepack enable pnpm`, or `npm install -g pnpm`). With `SILT_SKIP_WEB_BUILD=1` it builds `silt` without the web UI, and with `SILT_SKIP_PLUGIN_BUILD=1` without the shipped plugins.

## From a clone
In a clone of the repository, `just install` builds and installs `silt`, the desktop app and the speech helper `silt-voice` into `~/.cargo/bin`, with a launcher for the app. `just install-cli` installs `silt` alone. On Windows, `just install-wsl` builds the Windows side with Windows' own cargo, from WSL ([Windows and WSL](windows.md)). A build from a clone is a dev build, and updates itself (below). Building the desktop app on Linux needs WebKitGTK 4.1; [Contributing](../contributing.md) lists what each part needs.

## Updating
After updating, `silt daemon restart` starts the new daemon, once agents the app started finish their turns, or at once with `--now`. Settings › Daemons does the same from the app, and says when a daemon still runs a build that was installed over. Update every machine and the server together when the changelog says the protocol changed.

You can also ask an agent running in Silt to schedule a restart. The agent calls `silt_schedule_restart` and continues its turn. The daemon restarts when every active turn on this machine finishes. An agent waiting for an answer or approval keeps the restart on hold. Choose **Manage restart** in the banner, then **Don’t restart** to cancel.

A nightly build says when a newer nightly is out: the sidebar shows **Update**, and Settings › Updates lists the new commits and links to the downloads.

A build from your own clone is a dev build. By default it follows `main`. When an update is available, choose **Update** in the sidebar or run `silt update`. Silt fast-forwards the installed checkout and runs `just update` there. It leaves the checkout alone if you switched branches, edited tracked files or have commits missing from the source. Run `silt update --check` to check without installing.

### Choosing an update source

On a clean branch that tracks a trusted fork, run `just install` and turn on **Allow updates from this branch** in **Settings › Updates**. For a branch named `personal`, you can also run `git config --local branch.personal.siltUpdate true`. Updates run code from the selected source on your machine.

Choose **Edit source** to enter a GitHub repository (`owner/repository`) and branch. **Save source** verifies the branch over HTTPS. This setting applies only to updates for the current local branch. Git pull and push settings stay unchanged. Choose **Use Git tracking** to follow the branch’s Git upstream again.

For a custom GitHub source, **Upstream** compares the published branch with `Urcra/silt`’s `main`. The sidebar shows how many upstream commits your branch lacks. Select the count and choose **View differences** to compare on GitHub. Bring upstream changes into your fork separately.

**Restart daemon** waits for active turns to finish and confirms the running version when the daemon returns. **Restart now** ends active turns. If the desktop app or its web interface changed, choose **Relaunch desktop** to load the new build. Your agents keep running through the relaunch.
