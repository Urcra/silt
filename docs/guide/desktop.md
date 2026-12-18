# The desktop app

The desktop app is where most work in Silt starts. It shows the workspace of this computer's Silt in a window, and of your other machines: each WSL distribution on Windows, and computers you reach over SSH. Everything in [The workspace](web-ui.md) and [Working with an agent](working-with-agents.md) works the same in it; this page covers what the app adds.

## Installing it
The [nightly release](https://github.com/Urcra/silt/releases/tag/nightly) has the app for each platform, built from `main` each night:
- **Linux:** an AppImage, a deb or an rpm.
- **macOS:** a dmg for Apple silicon and one for Intel.
- **Windows:** an installer, or an MSI.

Each carries the `silt` it was built with, so the app needs nothing else installed. Nothing is signed yet: macOS's Gatekeeper and Windows' SmartScreen warn the first time. From a clone, `just install` builds and installs `silt` and the app (`silt-desktop`) together, with a launcher, and on Windows `just install-wsl` builds both sides from WSL ([Windows and WSL](windows.md)). [Install and update](install.md) has the rest.

On Linux, dictation in the app also needs GStreamer's good plugins: `gst-plugins-good` on Arch, `gstreamer1.0-plugins-good` on Debian and Ubuntu.

## What it runs
The app runs no daemon of its own. It asks `silt` for this machine's daemon, starting it if none runs, and shows that daemon's web UI in its window, as `silt open` would in a browser. When the daemon stops or restarts, the window follows it, and starts it again while the window is open.
- **Closing the window** ends the app and nothing else: the daemon, its watchers, sync and the agents it started keep running.
- **One app at a time.** Opening it again brings its window forward, and `silt open` in a terminal shows the project there rather than in your browser.
- **Links.** `silt://open/<path>` opens one of the app's pages, such as a thread's permalink, in the window. Other links, such as one in an agent's reply, open in your browser.
- **The page can't reach your computer.** The window shows content other people and agents wrote, so the page gets nothing of the app's: the app only answers a few requests it checks, such as switching machines or files you pasted.

## Machines
The machine menu at the bottom of the sidebar lists the machines the app knows: **This computer**, each WSL distribution with `silt` in it, and the machines you added over SSH. Picking one shows its workspace in the same window. The app keeps the last machine shown ready, so switching back to it is quick.
- **All machines** lists every connected machine's threads in one sidebar. A thread on another machine opens there, and New thread asks which machine to start on, with whether each has a clone of the project.
- **At launch,** the app starts the daemon of each WSL distribution it knows, so their watchers and sync run whichever is shown.
- **Over SSH,** the app forwards the other machine's daemon, so it opens no ports and needs no server, and can install or update Silt there ([Machines over SSH](machines.md)).
- **Settings › Machines** adds and removes machines, and sets how another machine's threads are marked in the list.

## Files from your file manager
On Linux, files copied in a file manager and pasted into the composer, or dragged onto it, are attached as if picked with **+**. The app hands each file to the page once, and only right after you pasted or dropped it.

## Updates
The app says when a newer build is out, in the sidebar and in Settings › Updates. A nightly build links to the new nightly's downloads; a build of your own clone updates itself, and the app asks to relaunch when its code or the web interface changed ([Install and update](install.md#updating)). Installing a newer nightly in place, from the app, comes later.

## Not yet
A tray icon with what needs you, native notifications, and signed packages that update themselves are planned in the [desktop app milestone](https://github.com/Urcra/silt/milestone/2). Until then, the hosted app and phones carry [notifications](hosted-app-and-phones.md).
