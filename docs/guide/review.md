# Reviewing an agent's changes

Every change an agent makes is in its thread, credited to the turn and the tool call that made it, whichever agent it is. You review it in the thread, comment on lines, and send the comments back to the agent as one prompt, much as you would review a colleague's pull request. Merge requests between forks are in [Forks and merge requests](forks-and-merge-requests.md).

## Beside the conversation
The panel's toggle in the header counts what the thread changed, and opens the changes beside the conversation; **Expand** in the panel's header shows them across the page. On a fork, the header has **Offer as merge request**. Details names the branch the thread's latest commit went on, beside its commits.

Under the panel's tabs, a toolbar says how many files the diff shows and how much changed, and what it compares: the last turn, the thread's start or `main`. Its view button sets the layout, Unified or Split, and what the diff leaves out. **Hide git's changes** leaves out what git rewrote when the agent, or you between turns, ran a pull, checkout, rebase, reset or stash, here, in the expanded review, in the turns' changes and in merge requests, until you untick it. On a thread another agent worked beside, **Hide other agents' changes** does the same for that agent's edits. Comments made with either on land on the right lines. To review it, the "+" beside a line comments on it, a drag from it takes several lines, and deleted lines take comments too. Add single comment keeps one at once; Start a review keeps comments pending, in this browser. A pending comment follows its text as the agent edits the file; one whose lines are deleted shows apart, with the lines it was on.

While this machine is still recording the thread's files, as after an agent moved or wrote thousands at once, a note above the diff says so and how many are left ("Recording 12,400 files"), and the diff shows what's recorded so far; the conversation goes on meanwhile.

**Finish review** opens over the diff with a note and asks what the agent gets:
- **Request changes**: the note and every comment as one prompt, sent now or once the running turn ends;
- **Request changes, stopping the turn**, while the agent works;
- **Mark reviewed**, in the expanded review: nothing to change, and the next review starts after this turn;
- **Keep as comments**.

With no agent running from Silt, the review is copied to paste into the agent's terminal. A sent comment says Sent and stays open until you resolve it.

## The expanded review
⇧D, or the expand button in the panel's header, opens the changes across the page, at `/t/<id>/review`; Esc or **Conversation** goes back. On the left are the files, with Seen to tick each off as you look at it: a file ticked off comes back half-ticked when the agent changes it again, and the lines new since are marked at their edge. The diff is split, follows the agent's edits as they land, and each hunk names the turn that wrote it, a link to it in the conversation. **Turns** shows one turn's changes, or a range of them with shift-click; it starts after the turn you last marked reviewed. Its keys: j and k for files, n and p for hunks, ] for the next file not seen, c to comment, v for Seen, t for the hunk's turn, s for the layout, / to filter and ⌘⏎ to finish. Seen and the turn reviewed through are yours, and follow you to your other machines.
