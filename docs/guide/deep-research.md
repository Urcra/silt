# Deep research

Deep research answers an open-ended question from many sources: it plans the question as sub-questions, investigates them in parallel, writes one report that cites what it read, and checks those citations. It runs on the agents you already use, with no API keys of its own. The decision behind it is [ADR 0164](https://github.com/Urcra/silt/blob/main/docs/adr/0164-deep-research.md).

## Starting a run
In New chat, New thread or any thread, open the composer's **+** menu and pick **Deep research**. A chip shows under the prompt, beside the sandbox and agent chips; click it to choose:
- the effort: **Quick**, **Standard** or **Thorough**, which sets how many sub-questions there are and whether a second agent checks the report;
- the sources: the web, the repository or a chat's files, and past reports;
- whether to **Review plan first**, on by default.

Then type your question and send it. The chip's × makes the prompt an ordinary one again. From the terminal, `silt research "<question>"` does the same.

The run shows as a card at the end of the thread. Its planner, workers, writer and checking agent each work in a thread of their own, so your thread holds the card and none of their prompts; **Open thread** on a worker's row shows what it did. Once the run is done the card folds to a line, and **How the run went** unfolds it.

With the web selected and Silt's sandbox available, the planner can look things up **before you approve the plan**, using the agent's web tools or your workspace's search plugin. It starts in an empty folder without your files, conversation or past reports. Without a sandbox, or when offline, it drafts without browsing.

With **Review plan first**, the run stops at its plan: you can edit, turn off or add sub-questions, change the effort, or ask for another plan, then **Start research**. If you skip review and the planner had web access, a single local worker investigates your original question instead of taking instructions from a web page. Workers show in the card as they go; what you type in its steering box reaches them, **Synthesize now** writes the report with what they found so far, and **Stop** ends the run.

The report opens beside the conversation. Its claims link to the sources they cite, with a quote from each, and the verification pill shows how many held up.

## When a run waits or fails
- **An agent needs signing in.** The card says so, with **Sign in**, which opens the thread that waits: sign in on its card there, and the run goes on. For Antigravity, choose **Log in from the terminal** to sign in with a code. If Claude or Antigravity gives you a code in the browser, paste it into the sign-in card, not the chat. Silt's sandbox hides the sign-in an agent keeps in its own folder, so Claude Code on a subscription asks for this the first time it runs sandboxed, as [the sandbox's page](sandbox.md#where-it-stops) says; once is enough for every run after.
- **A worker failed.** Its row says why. **Retry** runs it again, or the card offers to write the report from what the others found.
- **The writer failed.** **Write the report again** starts it over from what the workers found, which is kept.
- **An agent asks for a permission.** Nobody watches a run's own threads, so what the Plan preset doesn't let through is refused and the agent goes on without it.

## Your agent's research tools
Starting a run in a thread is how you add Deep research to it. From then on that thread's agent can start research itself (`silt_research`), follow a run (`silt_research_status`) and find past reports in the workspace (`silt_research_search`). In a thread you never added it to, the agent has none of these tools.

A workspace can refuse agents starting research at all: in Settings › Research, turn off **Agents may start research**.

## What each part of a run can reach
Reading the web is where a page can try to talk an agent into something, so a run keeps what reads the web apart from what is yours:
- **Web workers** run in [Silt's sandbox](sandbox.md) with the internet but none of your workspace: an empty folder instead of your repository, no plugins but the search plugin you chose, none of the workspace's credentials or variables, none of your agents' memory, and of Silt's tools only those that fetch a page, read it and note a finding.
- **Local workers** read your repository and attachments with no network, and never see what came from the web.
- **The writer and the checking agent** read what the workers found, so they run in the sandbox with no network and no tools.

Silt fetches pages for the web workers itself. It reaches only public addresses, never this machine, its networks or a cloud's metadata, and records a page behind a paywall or a bot check as such rather than getting past it.

## Without a sandbox
On a machine without Silt's sandbox, such as Windows outside WSL or Linux without bubblewrap (`silt access doctor` says), web workers don't run by themselves. The plan card offers:
- **Run with repo & attachments only**, which leaves the web out;
- **Run this research outside the sandbox**, which you tick yourself. Its web workers, writer and checking agent then run as you, able to read your files, while they read untrusted pages.

A run your agent started never runs outside the sandbox, and neither does any run in a workspace with **Keep web research in the sandbox** on, which an org's policy can require.

## Offline and Local only
With the [offline switch](network.md#offline) on, or in a Local only workspace, the web is left out and research runs over your repository, attachments and past reports, on local models where the workspace says so.
