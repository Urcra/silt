# Multi-repo projects: one thread across several repositories

Some work spans more than one repository: an API and the storefront that calls it, a library and the app that uses it. A multi-repo project puts them in one folder, each repository at a folder of its own, and its threads work across all of them. One thread holds the whole change and its conversation. You fork it, hand it off and merge it back as one, and a merge request reviews every repository's files together.

## Make one
In the web UI, open the project picker on New thread, choose **New**, then **Several repositories**. Settings › Projects › **New multi-repo project** opens the same form.
- Give the project a name and a folder for it. The folder must be new or empty.
- Add its **members**. Each is a project on this machine, or only a folder of one, such as `packages/js-sdk` of a monorepo. Each member gets a folder in the project, named after it; rename it there if you like.
- Every member must be in the same workspace, and so sync with the same server ([Workspaces](workspaces.md)).

Making it lays out the project's folder: a link at each member's folder, to its clone or to the folder in it. Open the folder in your editor to see the members side by side.

The project syncs like any other. Others in your org see it, and see its threads only if they can see every member: a private member keeps the project's threads private ([Sharing and who sees what](sharing.md)). A member a thread already holds keeps its folder, though it can still be removed. Once the project has threads, only the org's admins change its members.

## Start a thread
Pick the project in New thread, or run `silt claude` in its folder. The agent starts in the project's folder, with every member at its folder, and reads each repository's own instructions as it goes into it. Its git commands work inside a member, where each is its own repository.
- **Local** works in the project's folder, so in your clones, through the members' links.
- **Worktree** gives the thread a checkout of the project under its folder's `.silt/checkouts`, with a checkout of each repository of its own, so your clones stay as they are.
- **Cloud** isn't offered: a cloud session starts from one repository.

A session started inside a member's folder belongs to that member's own project, as one started in its clone does. Start in the project's folder for a thread across them all.

## Changes, commits and merge requests
A thread's Changes, and a merge request's files, are grouped by member, each with what changed in it. A commit in a member's repository is the thread's, named by its member. Commits a member's origin doesn't have travel with the thread, so another machine can continue from them.

On GitHub, GitLab or Forgejo, a pull request is one repository's. Open one from the thread's branch in each member it committed in; the server's comment on each links the thread, which shows them all ([Git notes, blame, pull requests and the Agent SDK](git-and-forges.md)).

## Continue on another machine
The other machine needs a clone of every member: add them as projects there first. The project then appears from the server, and needs a folder on that machine. In the web UI, give it one in Settings › Projects, under **Its folder here**. Then resume the thread as any other ([Hand off between machines](handoff.md)):
```bash
silt resume <thread>
```
It gets a checkout of the project, with each repository at the thread's commit. With `--here`, it works in the project's folder instead: each member's clone must be clean, and is moved to the thread's commit.

## What's left for later
- Silt doesn't watch a member's folder between turns yet: edits you make there by hand are recorded when the next turn starts, rather than as you make them.
- Git notes aren't written in a member's repository yet.
- In Silt's sandbox, git doesn't run inside a member that is a folder of a repository, as the repository is above what's mounted.
