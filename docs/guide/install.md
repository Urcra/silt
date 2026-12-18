# Install and update

Silt is one binary, `silt`: the CLI, the daemon on each machine, and the server. The desktop app shows its workspace in a window. Install both on each computer you work on, and `silt` alone on a server or a machine you reach over SSH.

## The desktop app
There's no stable release yet. The [nightly release](https://github.com/Urcra/silt/releases/tag/nightly) has `main` built each night: the desktop app as an AppImage, deb or rpm on Linux, a dmg for each kind of Mac, and an installer or MSI on Windows, each carrying the `silt` it was built with. It also has `silt` alone for each platform, with `SHA256SUMS`. Nothing in it is signed yet, so macOS and Windows warn the first time. [The desktop app](desktop.md) covers what it does.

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

A nightly build says when a newer nightly is out: the sidebar shows **Update**, and Settings › Updates lists the new commits and links to the downloads.

Built from a clone of your own with `just install`, Silt is a dev build and updates itself: when `main` moves past your build, the sidebar shows **Update**, and Settings › Updates lists the new commits, fast-forwards your clone's `main`, runs `just update` there and shows each step. The daemon restarts on the new build once no agent is mid-turn, or at once with **Restart now**, and the desktop app asks for a relaunch when its code or the web interface changed. `silt update` does the same in a terminal, and `silt update --check` only says whether an update is out. It leaves a clone alone if the branch changed or tracked files have uncommitted changes.

Dev builds follow `main` by default. To follow another branch, set its Git upstream and opt in locally. For example, on a clean `personal` branch tracking a trusted fork, run `git config --local branch.personal.siltUpdate true` and build with `just install`. Updates fetch that branch's Git upstream and only fast-forward. The update runs code from that upstream on your machine. You can also turn **Allow updates from this branch** on or off under **Settings › Updates** on the machine that runs Silt. The switch leaves Git’s remote and branch unchanged.

In **Settings › Updates**, choose **Edit source** to enter a GitHub repository (`owner/repository`) and branch. **Save source** verifies the branch over HTTPS. This choice applies to updates for the current local branch only. It leaves Git pull and push settings alone. Choose **Use Git tracking** in the editor to restore them as the source. Updates can only fast-forward the installed checkout. **Restart daemon** waits for active turns to finish and confirms the running version when the daemon returns. If the window still shows the old interface, choose **Relaunch desktop**. Your agents keep running.

For a custom GitHub source, **Upstream** compares the published branch with `Urcra/silt`’s `main` during update checks. The sidebar shows how many upstream commits your branch lacks. Select that count to open Updates, then **View differences** to compare on GitHub. You can be up to date with your fork while it is behind Silt. Bring changes into the fork separately.
