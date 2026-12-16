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

**Worktree.** The thread's checkout is `<project folder>/.silt/checkouts/<thread>/`. Each repository member in it is a managed checkout of its own clone, made as ADR 0002 makes one, at the member's base. A subfolder member's checkout is a sparse checkout of that subfolder, mounted at the member's path. A folder member is worked in place, as ADR 0147 does for every folder thread.

**Local.** Each member's clone, or the subfolder of it, is mounted at the member's path:
- in Silt's sandbox, as a bind mount;
- without a sandbox, as a link in the project's folder, with each clone watched where it really is and its paths mapped to the member's folder.

Starting a second Local thread where any member's clone has an agent working says so and offers Worktree, as for one repository (ADR 0044).

**Cloud is refused** for a multi-repo project for now. `claude --cloud` starts from one repository.

**Writes from peers** go through `silt_checkout::is_writable` as anywhere. It refuses `.git` at any depth as it does today, and now also `.silt/checkouts` under each member, not only at the root.

**The sandbox** mounts each member read-write and each member's `.git` pointer, config, hooks, `commondir` and `.silt/` read-only, as `repos_in` already does for a workspace's extra folders. `RunPaths` holds a list of members in place of one git dir.

### Git
**Commits go to each member's own repository.** A thread's branch keeps one name in every member it commits in. Notes are written in the member that has the commit, with its own paths (ADR 0042).

**The server's mirror** stays one bare repository per family (ADR 0009), with a ref per thread and member, `refs/silt/threads/<thread>/<member>`. Members' histories are unrelated in it, which git doesn't mind.

**Forge pull requests are one per repository,** since forges have nothing wider. The bridge posts its comment on each member's pull request from the thread's branch, and the comment lists the other members' pull requests beside the thread's summary.

### The server
**Every member must be in one org, one workspace, and the project's home server.** Making the project refuses otherwise, and says which member doesn't fit. Registering a thread checks the org's claim for each repository member (`takes_thread`), not just one.

**Someone sees a multi-repo project and its threads only if they can see every member.** The project's own visibility then applies as a project's does (ADR 0013). A member's project page lists the multi-repo projects it's in, for those who can see them. It doesn't list their threads, which a person who sees the member may not be allowed to see.

`GET /v1/projects` lists multi-repo projects with their members, through `silt_proto::view`, so the daemon's `/api` and the server's `/app/api` answer alike.

### Resume and handoff
**A resume needs a clone of every member.** For those missing on the machine, the thread offers to clone them from their origin, or from the mirror where origin lacks the base, then goes on, as AddProject clones one (ADR 0023). Each member's base is checked and fetched in its own clone.

**Capture without a daemon** finds the project the same way the daemon does: `silt claude` run at or below the project's folder records a thread of the project. Run in a member's clone directly, it records a thread of that member's own project, as today (ADR 0018).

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
