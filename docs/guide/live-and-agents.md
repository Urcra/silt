# Live collaboration

Two or more people can work on one thread at the same time: see who else is there and what they look at, edit its files together, and prompt its agent with everyone's drafts. Silt is async first, so most work moves between people by [forks and merge requests](forks-and-merge-requests.md) instead; this is for when you want to be in one thread together.

## Working on a thread together
1. The thread's owner shares it: `silt thread share <thread> <user>` (`--remove` to undo). Anyone who can see a thread can comment on it; only its owner and collaborators can change it.
2. Everyone opens it in the web UI with `silt open`.

The thread page then shows, live:
- **Who else is here**, the file and line they have open and their draft of the next prompt. "Follow" next to someone shows you what they look at, file and line, as they move; picking a file or typing stops following.
- **The thread's files.** Edits made in the browser merge with everyone else's as they type and reach the owner's checkout.
- **The agent at work**, if one was started from the web UI, with what it is saying right now.

## The agent in a shared thread
- **Send.** "Send" sends your draft together with everyone else's on the thread, each marked with who wrote it. Drafts clear once they were sent.
- **Its machine.** The agent runs on its owner's machine, in the thread's checkout, as any agent the app starts ([Your agents](agents.md)).
- **Its sandbox.** Turn on Silt's sandbox, or the agent's own, in threads shared with others: the agent reads their content, which can carry instructions ([Silt's sandbox](sandbox.md)).
