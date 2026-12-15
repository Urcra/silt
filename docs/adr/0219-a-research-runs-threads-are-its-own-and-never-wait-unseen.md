# 0219: A research run's threads are its own, and never wait unseen

- Status: accepted
- Date: 2026-12-15
- Amends: [ADR 0164](0164-deep-research.md) (where a run's planner, web workers, writer and critic run, what a run does when one of them needs a sign-in or a permission, and where the composer's pill sits)
- Builds on: [ADR 0059](0059-chats-without-a-project.md) (a chat's folder is a repository of its own), [ADR 0056](0056-signing-an-agent-in-from-the-web-ui.md) (the sign-in card), [ADR 0167](0167-a-sandboxed-claude-signs-in-with-a-token-silt-keeps.md) (a sandboxed Claude's kept sign-in)

## Context
Deep research (ADR 0164) was built without ever being run on a real machine. Run on one, with Claude Code and Antigravity, no run got past its plan ([#911](https://github.com/Urcra/silt/issues/911)):
- **Web workers, the writer and the critic never started.** Each was a fork of the person's thread bound to an empty scratch folder. A checkout is a git repository, the scratch folder wasn't one, and had it been, a fork's checkout holds its family's files: the repository the web worker must not see.
- **A local worker took the person's checkout.** Binding a fork to the parent's folder hands it the checkout of a thread whose agent is idle, which the parent's is between a run's stages.
- **Every question started agents with nothing to read.** A sub-question tagged with past reports, which no worker can read, got an offline worker beside its web worker.
- **A sign-in failed the run.** Silt's sandbox hides an agent's stored sign-in (ADR 0167), so each sandboxed worker of a person who never signed a sandboxed Claude in failed at once, and the card didn't say where to sign in. The turn that failed for want of it also read as a worker that finished, with nothing found.
- **A permission stalled it for good.** A run's threads are folded away, so an agent that asked to run a command, as Antigravity's verifier did, waited on a card nobody saw.
- **The report was lost or unreadable.** The writer was told to send a report without being told its shape, so what it sent was shown as its JSON; a summary longer than an artifact's description failed the run after its last stage; and in a thread no agent had run in, the report was recorded under a session no reader knows, so it never showed.
- **The planner filled the person's thread** with its instructions and the plan's JSON, and left the thread on Plan.
- **The composer's pill sat over the prompt's text**, in the slot for attached files, drawn unlike the chips beside it.

## Decision
**A run's threads are threads of its own, each in a place that holds only what its part may read, and none of them ever waits on a card the person can't see.**

- **Web workers, the writer and the critic are chats of their own** (ADR 0059): each in an empty folder under `$SILT_HOME/research/<run>/`, made a chat's repository and marked with the run's workspace, so its rules apply. A thread there holds none of the person's files or conversation, where a fork would hold both. Tried again, a worker gets a new folder.
- **The planner and local workers are forks that share the parent's checkout**, with a checkout of their own beside it rather than the parent's.
- **Every stage runs outside the person's thread.** The planner works in its fork, so the person's thread holds the run's card and neither its prompts nor their answers, and keeps the permissions it had. The card says what was asked.
- **Only the person's files get a local worker:** the repository, or a chat's folder that holds files. Past reports and plugins start none. The web left out of a run's sources is not put back for a sub-question with nothing else to read.
- **A part that needs a sign-in waits for it.** Its worker stays running, the run's card says an agent needs signing in and links to the thread to do it from, and its prompt goes again once it is (ADR 0056). A sign-in kept for one sandboxed thread serves the rest (ADR 0167), so the run's other threads waiting on the same agent are started again with it.
- **A permission or question in a run's own thread is refused at once,** and the agent goes on without: nobody is there to answer it. What a part may do by itself is what the Plan preset lets through.
- **A turn that failed is a part that failed,** with the agent's own reason, not one that finished with nothing.
- **The writer is shown the report's shape** by example, and asked once more when what it sent doesn't fit, saying why. Only then is its text made a report as prose.
- **A report is never lost to an artifact's limits:** its title, summary and note are cut to fit. Recorded in a thread no agent has run in, it goes under a session of ACP's kind, which every reader knows. A run that failed after its workers finished offers to write the report again from what they found.
- **A report names its verifier only once its verdicts are in.**
- **The pill is a chip in the composer's own row,** beside the sandbox and agent chips and drawn as they are, with its × beside it. Its panel is a popover like theirs: effort, sources, review plan first, and whether this machine can sandbox what reads the web. Plugins and, in a project, attached files are not offered as sources, as nothing reads them.
- **The + menu's item stays as it was,** checked while the next prompt is a research question; picked again, or with the chip's ×, the prompt is an ordinary one.
- **The run's card ends the conversation while it matters:** while the run goes or waits, and once ended until something is said after it. Done, it folds to a line with the report's checks and **Open report**, as the report's own card above it names the report; how the run went unfolds. The strip over the composer is gone, as it repeated the card beside it.
- **A run that waits on the person says so as a plan does:** its card takes the amber border and its thread is in Needs you, for a plan to approve and for an agent to sign in.

## Consequences
- A run reaches its report on a real machine: checked with Claude Code planning, investigating on the web and in the repository, and writing, and Antigravity verifying.
- A run's own threads show as chats' and forks' threads on another machine a server syncs them to, where no run folds them away ([#924](https://github.com/Urcra/silt/issues/924)).
- A sandboxed Claude still has to be signed in once from a thread's card before sandboxed research works. The card now says so and waits, rather than failing.
- A part whose agent needs a tool the Plan preset doesn't allow goes without it, which can make for a thinner finding, rather than stalling the run.
- Research still does files' work on the agent's side of the daemon, where it starts threads and checkouts ([#925](https://github.com/Urcra/silt/issues/925)).
- A web worker finds pages with its agent's own search, or the workspace's search plugin: Silt gives it none ([#926](https://github.com/Urcra/silt/issues/926)).
