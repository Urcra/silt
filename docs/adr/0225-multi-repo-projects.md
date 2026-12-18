# 0225: Multi-repo projects: one thread across several repositories and folders

- Status: accepted
- Date: 2026-12-16
- Amends: [ADR 0023](0023-projects.md) (a project is no longer always one repository), [ADR 0102](0102-agents-ask-for-folders.md) (folder grants are for reading, not for work across repositories)
- Builds on: [ADR 0002](0002-git-strategy.md), [ADR 0009](0009-sync-and-handoff.md), [ADR 0016](0016-untrusted-peer-content.md), [ADR 0018](0018-daemon-optional-capture.md), [ADR 0032](0032-several-servers-and-local-projects.md), [ADR 0053](0053-projects-without-a-remote.md), [ADR 0065](0065-workspaces.md), [ADR 0147](0147-folders-without-git-through-a-git-directory-of-silts-own.md)

## Context
A project is one repository, named by its remote, or one folder, named by its path (ADR 0023, 0053, 0147). A thread works in exactly one, and that holds all the way down:
- `GitOp::Genesis`, `Committed` and `Bundle` name commits without saying which repository they're in;
- the store's `ThreadRecord` and the server's `threads` and `families` keep one `repo` each, and `projects` is keyed by it;
- a checkout holds one `Repo`, the sandbox mounts one git dir, and resume finds one clone.

Real features often span several repositories: a library and the app using it, a service and its client, a schema and its consumers. The only way to reach a second one is a folder grant (ADR 0102). The agent sees it, but its edits aren't captured, the grant stays on that machine, and a handoff, fork or merge request carries none of it. Those are the four things Silt is for (ADR 0006).

Two shapes were weighed (#952):
- **Linked threads:** one family per repository, plus a thread holding the chat. Each repository's history stays in its project. But fork, handoff and merge would have to move several families together, and the chat would live apart from the code it changed.
- **One family:** each member is a folder in one tree. The CRDT doesn't care what paths look like, so fork, handoff, merge requests, review and search work across every member as they are. The work moves to the edges: checkouts, git and the server's records.

The person chose one family.

## Decision
### The record
**A multi-repo project is a named set of members.** Each member has a **path**, its folder in the project, and a **source**:
- a project that is a repository, by its key as today;
- a folder without git (ADR 0147), by its path;
- a subfolder of a repository: the repository's key and the subfolder in it.

A member's path is one plain segment (`api`, `web`, `sdk`), checked as an id is before it becomes a file name (ADR 0016): no `/`, `\`, `..`, control characters, `.git` or `.silt`, unique in the project, case-insensitively. A member's path can be renamed until a thread uses it. From then on it never changes, since every path in that thread's history starts with it.

**Its key is `silt:multi/<id>`**, with a random `ProjectId` (a `u128` newtype in `silt-types`). It takes the place of the normalized remote wherever a project is keyed by a string: `ThreadRecord.repo`, the server's `projects`, `threads` and `families`, `project_homes` and `project_workspaces`. Nothing reads that string as a URL except for repository projects. Its members go in a table of their own, on the server and in the daemon's store.

**The project's own folder.** A multi-repo project has a folder the person picks when making it, empty or new, as New project does (ADR 0053). Silt records it as a folder without git (ADR 0147), with `silt.project` set to the key in its git directory's config. Files the agent writes at its top, such as a plan across the repositories, are captured and synced with the thread, and belong to no repository. The members appear in it as subfolders, as the next part says.

**Settings belong to the project:** name, visibility, default agent and preset, `git_notes`, `forge_comments` and its home. A member's own settings don't apply to the project's threads.

### One family, a folder per member
**Each member starts with a genesis of its own.** New `GitOp`s carry the member's path:
- `MemberGenesis { member, commit, branch, subfolder }`: the member's files start as this commit's tree, or the tree of `subfolder` in it, under the member's folder. A folder without git starts with the fixed empty commit (ADR 0147).
- `MemberCommitted { member, commit, branch }` and `MemberBundle { member, commits, blob }`, as `Committed` and `Bundle` are for one repository.

The existing ops keep meaning what they did, for families of one repository. The new ones change the wire format, so `PROTOCOL` bumps.

**Members can be added to a thread later.** A member added to the project reaches new threads. A running thread adds it from its Details panel, which appends a `MemberGenesis` from the member's clone at its head, and the agent gets the new folder at its next restart, as a granted folder does (ADR 0102). Forks and resumes read the members from the log, so they see the same set. A member removed from the project stays in the threads that have it; new threads start without it.

**A path's member is its first segment.** Everything that asks git about a path asks the member that owns it, with the path relative to the member's folder, or to the subfolder in its repository: bases, blame, attributes and filters, ignores, file modes, and the commits a diff leaves out (ADR 0069). A path in no member is the project folder's own.

### Checkouts
**The agent runs at the project's folder,** with each member as a subfolder. Agent CLIs read a repository's own instruction files as they go into it, and the folder itself is no git repository, so the agent's git commands work in a member and nowhere else.

**Worktree.** The thread's checkout is `<project folder>/.silt/checkouts/<thread>/`, recorded as a folder without git. Each repository member in it is a managed checkout of its own clone, made as ADR 0002 makes one, at the member's head. A subfolder member's managed checkout goes in the checkout's `.silt/member-checkouts/<member>`, and the member's folder links to the subfolder in it. A folder member is worked in place, as ADR 0147 does for every folder thread: its folder links to it.

**Local.** The project's folder is the checkout: making the project links each member's folder there to its clone, the subfolder in it, or the folder it is, so the person can open the folder in an editor too. Bind mounts would need the sandbox, and an agent that runs without one follows links as any program does.

Starting a second Local thread where any member's clone has an agent working says so and offers Worktree, as for one repository (ADR 0044).

**Cloud is refused** for a multi-repo project for now. `claude --cloud` starts from one repository.

**The checkout lists its members** in `.silt/members`: a line each, with the member's folder, the folder within its repository for a subfolder, and where its repository or folder is. `silt_git::Repo::discover` reads it, so every part that discovers the checkout routes each path to the member that has it: listing, ignores, filters, what differs from `HEAD`, and blobs. The checkout's own files leave out the members' folders and Silt's files.

**Writes from peers** go through `silt_checkout::is_writable` as anywhere. It refuses `.git` at any depth as it does today, and now also `.silt/checkouts` under each member, `.silt/members` and `.silt/member-checkouts`. A path may go through a link only at the checkout's top, where `.silt/members` names the member and the link points where the list says. Since no peer can write that list, a link of the person's own is still never followed.

**The sandbox** mounts what each member's link points to as a writable extra folder, through the checks ADR 0102 gives every folder, so git's config and hooks in it stay read-only: a repository member's whole clone, and only the folder a subfolder member shows. A managed checkout's git directory and the objects it borrows are mounted the same way. A subfolder member's repository is above its folder, so git doesn't run in it inside the sandbox.

### Git
**Commits go to each member's own repository.** A thread's branch keeps one name in every member it commits in. Git notes for a member's commits, written in the member's repository with its own paths (ADR 0042), are left for later: notes are off unless a project turns them on.

**A member's commits travel as bundles.** Each new commit of a member is recorded as `MemberCommitted`, and what its origin lacks as a `MemberBundle`, which a machine continuing the thread fetches into its own clone of the member. The server's mirror stays one bare repository per family, for the project folder's own refs (ADR 0009).

**Forge pull requests are one per repository,** since forges have nothing wider. The bridge posts the thread's comment on each member's pull request from the branch the thread committed on in that member, and the comment links the thread, which shows them all.

### The server
**Every member must be in one org, one workspace, and the project's home server.** Making the project refuses otherwise, and says which member doesn't fit. Registering a thread checks the org's claim for each repository member (`takes_thread`), not just one.

**Someone sees a multi-repo project and its threads only if they can see every member.** The project's own visibility then applies as a project's does (ADR 0013). A member's project page lists the multi-repo projects it's in, for those who can see them. It doesn't list their threads, which a person who sees the member may not be allowed to see.

`GET /v1/projects` lists multi-repo projects with their members, through `silt_proto::view`, so the daemon's `/api` and the server's `/app/api` answer alike.

### Resume and handoff
**A resume needs a clone of every member.** For those missing on the machine, the thread offers to clone them from their origin, or from the mirror where origin lacks the base, then goes on, as AddProject clones one (ADR 0023). Each member's base is checked and fetched in its own clone.

**Where a session starts.** `silt claude`, or the web UI, started at the project's folder records a thread of the project, and the agent works across members from there. A member's folder is a link, which the system resolves to the clone, so a session started in it is a thread of the member's own project, as one started in the clone is. Capture without a daemon takes the same step (ADR 0018).

### Workspaces
A multi-repo project is matched to a workspace by its key. Making it refuses when its members match different workspaces (ADR 0065).

### Folder grants
Folder grants (ADR 0102) stay for what an agent reads beside its work, such as a reference repository or docs. Work across repositories is a multi-repo project. When an agent asks for a folder that is a clone of a project in the same workspace, the approval card offers to add that project as a member, which applies to new threads.

## Consequences
- Every place keyed on `record.repo` keeps working for multi-repo projects through the key, but those that read a repository from it (the forge bridge, notes, origin URLs, cloud, resume's clone lookup) need a path per member. The survey on #952 lists them.
- `PROTOCOL` bumps for the new `GitOp`s, and its changelog entry says to update every machine and the server together.
- Migrations: members on the server and in the daemon's store; `projects` gains a kind.
- Two links per member, the clone and its mount, mean a Local thread without a sandbox depends on agents following links in the project's folder. Tools that report real paths name the clone rather than the member's folder; capture maps them back by the clone's root.
- A person who can see one member but not another can't see the project's threads at all, even the part in the member they can see.
- A subfolder member's commits touch only that subfolder. Another thread's uncommitted edits elsewhere in the same clone aren't this thread's, as with any Local thread.
- The web UI groups a thread's Changes, a merge request and review by member, as the mockups on #952 show: the project picker's New tab chooses between one folder and several repositories, the sidebar marks a multi-repo project and names its members, and Settings › Projects lists the members as a table.
- Cloud threads for multi-repo projects wait for a cloud mode that takes several repositories.
- Watching a member's folder between turns is left for later: a person's edits there are recorded at the next rescan, as a turn starts, rather than as they're made.
