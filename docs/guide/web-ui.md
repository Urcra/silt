# The workspace

The desktop app, `silt open` in a browser, and the hosted app on a phone all show the same workspace: your projects and chats in the sidebar, a thread's conversation with its agent, and its changes and artifacts beside it. This page covers finding your way around it. [Working with an agent](working-with-agents.md) covers a thread while its agent works, and [The desktop app](desktop.md) what the app adds.

`silt open` opens the web UI of your own machine on a new thread, in the project you ran it in. From there you start agents and work with them, and find your threads, their history and files, merge requests, search and the inbox. The server serves the same app for browsers and phones, see [the hosted app](hosted-app-and-phones.md), and your machine serves it to phones on your network with no server ([a phone on your network](hosted-app-and-phones.md#a-phone-on-your-network-with-no-server)).

With the desktop app installed (`silt-desktop` beside `silt` or on your `PATH`, which `just install` sets up from a clone), `silt open` shows the project there instead of in your browser; an app already open switches to it. `silt open --no-browser` prints the address instead.

## The first time
With no projects yet, the new thread lists the folders on this machine where your agents have run sessions, found without asking. **Start here** adds one as a project. You can also start a new project, open another folder or clone a repository. Silt offers to import the sessions it found, as `silt import` does; nothing is imported until you say so.

A folder that isn't a git repository starts threads too, without a `.git` added to it: Silt keeps a git directory for it in its data directory, under `folders/`, and its threads work in the folder itself, so Worktree and Cloud are off there. That directory's `info/exclude` lists what isn't recorded, such as other version controls' directories, `node_modules`, `target`, `build` and `dist`, and Unity's and Unreal's caches; edit it to record more or less, and the folder's own `.gitignore` files apply too. Like a repository without a remote, such a folder's threads stay on this machine until you give its project a server in Settings › Projects. Once you run `git init` in the folder, its threads go on in the repository.

When one scan of a thread's checkout takes in 5,000 new files, or 1 GiB of new files of 8 MiB or less, it's almost always a dependency or cache directory that isn't ignored yet. A card above the composer, and the project's row in Settings › Projects, say so and name the directory most of them came from. **Add to .gitignore** adds it to the repository's root `.gitignore`, a change in the thread like any other; **Ignore in this clone only** adds it to `.git/info/exclude`; in a folder without git, **Exclude** adds it to the excludes Silt keeps for the folder. Either takes its files out of the thread and leaves them on disk. **Dismiss** means the directory is meant to be recorded: this machine doesn't warn about it in that project again, until **Warn again** on the project's row.

## The sidebar
Every page shares the sidebar:
- **New thread** (`n`), **New chat** (`c`), **Search** (⌘K, the palette), **All threads**, **Merge requests** and **Inbox**.
- **Needs you:** an agent waiting on a permission or a plan, a merge request waiting for your review, or a mention. Answer a permission or approve a plan right there.
- **Pinned.**
- **Chats:** your chats, in the same order as a project's threads (see [chats](#chats)).
- **Projects:** Projects with activity in the last five minutes or an agent at work appear first, in alphabetical order. The rest follow in order of most recent activity. Within each project, active threads come first by title, followed by the rest, newest first. Pinned threads are ordered the same way. A spinner marks an agent at work; amber marks one waiting on you. Snoozed and settled threads, and those untouched for two weeks, are behind a "Show" link under the project. Projects with nothing newer than that fold into one **Older projects** row at the end. Anything running or waiting on you stays in view however old. A project's `+` starts a thread in it.
- At the bottom, this machine and its running agents, and **Settings**.

What changed since you last looked is marked unread.

Right-click a thread in the sidebar or on All threads for its menu; its **⋯** on hover, or a long press on a phone, opens the same one. From there, or the palette:
- **Pin** a thread to keep it at the top.
- **Snooze** it for an hour, until tomorrow, or until something happens in it.
- **Settle** it once it needs nothing more.

These are yours alone, and follow you to your other machines through the server. The same menu has **Copy thread ID**, the id `silt resume` and `silt fork` take in a terminal, **Fork**, **History of this thread**, which opens the history graph on the thread's family, **History graph** and **Join live**.

The top of the sidebar is the workspace you're looking at: its name and its server. Pick it to narrow everything to one server, which is one org, or this machine (see [several servers](servers.md)); its menu also shows which account you're signed in as on each server.

The bottom of the sidebar is the machine this window shows, and how it stands: `Synced · 2 running`, or `Sync failing` when it can't reach its server. Its menu opens **Devices and sync** and, in the desktop app, your other machines. An update in progress shows just above it. A thread another of your machines holds says so: `On homelab · 2d`.

## The palette
⌘K (Ctrl+K elsewhere) opens the command palette. It holds actions, threads and history, and shows each action's shortcut.

## Starting a thread
The new thread asks "What should we work on in *project*?". The project's name is the picker: the projects on this machine, a new project, a folder to open, a repository to clone, or one of your workspace's projects to clone here. `n` starts in the current project; `shift+n` opens the picker. In the picker, type a project's first letter to move to it, and type the letter again to move on to the next project that starts with it.

**New** makes a project from nothing: give it a name and the folder to put it in, and Silt makes the folder with an empty git repository. Its first commit and its remote are up to you and the agent. A repository without a remote is named by its folder, and its threads stay on this machine; once it has a remote, its threads move to the remote's project.

In the composer:
- **Agent:** any ACP agent ([which agents](agents.md#which-agents)), and its **mode**.
- **Permissions:** one of the five [presets](working-with-agents.md#permissions).

Under it, where the agent works:
- **Local**, the default: in your clone as it is.
- **Worktree:** a checkout of its own under `.silt/checkouts`, from a base branch.
- **Cloud:** a Claude Code cloud session or a Codex Cloud thread, through your own `claude` or `codex` (see [cloud sessions](cloud.md)).

The project can suggest the agent and permissions (`silt project set`). The agent's model and thinking level are offered as it last ran. **Commands:** typing `/` at the start offers the agent's own commands, such as Claude Code's and your skills, or Copilot's, as it lists them over ACP: ↑ and ↓ move, ⏎ or Tab fills one in, Esc closes the list. The prompt goes to the agent as you wrote it, which runs the command. ⏎ starts the thread and opens it; ⇧⏎ starts a new line. The composer's **+** attaches files, offers the commands, starts the thread in the background, or saves the prompt as a draft. On a touch screen, where ⏎ starts a new line, an arrow starts it. Drafts and the project's recent threads are listed under the composer to pick up. Every composer grows with what you write, up to half the page, and keeps it when you go elsewhere and come back, in that browser tab.

## Chats
A chat is a thread that belongs to no project: a question, some research, a quick script. **New chat** (`c`) asks "What do you want to know?" over the same composer as New thread, with only what a chat needs: attachments, the agent and its model, and the permissions. There's no project, no Local, Worktree or Cloud, and no branch.

- **Its folder.** Each chat works in a folder of its own, a small git repository under `chats/` in Silt's data directory, where the agent can save what it finds. The chat's **Files** panel shows them. Settings › Chats can put new chats' folders somewhere you browse, outside any repository that would take them in.
- **Private, and on your other devices.** A chat is visible only to you until you share it, and it syncs to your server like any thread, with its files: **Resume** on another machine makes a folder there with them, and **Fork** gives the fork a folder of its own.
- **Full access.** A chat starts with full access, as its folder holds only what its agent wrote. Settings › Chats changes the default; each chat can pick another.
- **Into a project.** Right-click the chat in the sidebar for **Move to a project…**: **Make it a project** makes the chat's folder a project of its own, with the chat in it, and **Continue in a project** starts a thread in one of your projects from the chat's conversation, with its files copied to a folder there.

From a terminal, `silt chat` runs Claude Code (or another agent CLI, `silt chat codex`) in a new chat; `--about` names its folder. `silt claude` run outside any repository says so and points to `silt chat`.

## A thread's page
- **Header.** The title, then Fork, Share, and the panel's toggle, which opens Changes, Artifacts and Details beside the conversation. The rest is on the thread's right-click in the sidebar.
- **Composer.** With no agent running, pick one from the composer's chip and send: the agent starts in the thread with your draft as its first prompt.
- **Turns.** The conversation, by turn, with what each turn changed. Each turn also has "fork from turn N", "revert to turn N" and "copy link".
- **Changes.** What the thread changed, with a toolbar for what the diff compares and leaves out, comments on lines and **Finish review**; ⇧D opens it across the page. See [Reviewing an agent's changes](review.md).
- **Artifacts.** What agents made for you in the thread, and the images and videos they showed; each artifact opens beside the conversation. The tab shows once there is something in it.
- **Details.** The handoff; the thread's lineage, what it was forked from and its forks, when it has any; its commits and branch; comments on code; and what its agent's sandbox reaches, the grants in force and the plugin calls made.

On a phone, the list of threads is the home page and New thread opens from it; the menu at the left of each page's header opens the sidebar. A long press on a thread opens the menu a right-click does.

[History and search](history-and-search.md) and [forks and merge requests](forks-and-merge-requests.md) have the details.

## Settings
Settings, the cog at the sidebar's bottom right, has two groups:
- **Workspace:** **Workspaces** (their servers, defaults and rules), **Plugins**, **Auto**, **Research**, **Projects**, **Org** and **Design systems**. An org's admins get its own group too: Members, Policy, Claimed projects and Sync.
- **You:** **Devices and sync**, **Machines** (in the desktop app), **Chats**, **Memory**, **Local models**, **Dictation**, **Notifications**, **Appearance**, **Text and layout**, **Updates**, **Daemons**, **Network**, **Usage**, **Storage** and **Logs**.

Appearance picks a light and a dark theme from Silt's own and yours, imported from VS Code or Zed or written yourself; Text and layout sets the zoom, text sizes, fonts and spacing over it; see [Themes](themes.md). Network has a switch for each thing Silt connects to on its own, and **Offline** for all of them; see [What Silt sends over the network](network.md). Usage is in [Usage and cost](usage.md). The hosted app shows only what applies to it.
