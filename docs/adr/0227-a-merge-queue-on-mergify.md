# 0227: A merge queue on Mergify

- Status: accepted
- Date: 2026-12-16
- Amends: [ADR 0130](0130-the-whole-gate-on-every-pull-request.md) (`/claude merge` queues rather than merges, and CI's pass on a head stands whatever its base was)
- Builds on: [ADR 0131](0131-the-gate-runs-on-the-pull-request.md), [ADR 0139](0139-macos-and-windows-ci-advisory-at-first.md)

## Context
`/claude merge` (`.github/scripts/claude.sh`) merged only a head whose gate passed on the base as it still was at the merge. That kept `main` green, but it made merging serial. Each merge moved `main` and so invalidated every other pull request's gate, and the gate takes 25 to 35 minutes in CI. With a dozen pull requests or more ready, each one waited for a fresh gate after every merge before it, and since ADR 0130 a moved base got that change gated twice: in `claude.yml` and in CI.

A merge queue tests a pull request on `main` with the pull requests ahead of it merged in, and several such states at once, so ready pull requests merge at the pace of one gate per batch rather than one per pull request. GitHub's own merge queue is offered only on repositories that belong to an organization, and this one belongs to a person.

## Decision
**Pull requests merge through Mergify's merge queue** (`.mergify.yml`). Its GitHub app is installed on the repository, and it's free for open-source projects.
- A pull request joins the queue once all four `Gate (…)` checks passed on it, it isn't a draft, it has no conflicts, and no review threads or change requests are open. It joins with the `queue` label (Mergify's auto-merge, which needs Merge Protections turned on in Mergify's dashboard) or with `@mergifyio queue` from someone with write access.
- Mergify batches up to five queued pull requests and tests up to three batches at once, each on top of the ones ahead of it. It tests each batch as a draft pull request from a `mergify/merge-queue/` branch of this repository. `ci.yml` already runs on `pull_request`, so a batch gets the same four gate jobs as any pull request, and its `merge_conditions` are those four checks. A batch that passes merges each of its pull requests with a merge commit of its own, as `/claude merge` did. One that fails is split until the pull request that broke it is found, and the rest merge.
- A pull request taken out of the queue gets the `dequeued` label, which keeps the `queue` label from putting it straight back in. Removing `dequeued`, or `@mergifyio queue`, queues it again.

**`/claude merge` gates and fixes, then queues.** Its gate, fix rounds and wait for CI stay as they were. At the end, rather than merging, `claude.sh` removes `dequeued` and adds `queue`, still only for the head the gate passed on, with no review left open. It no longer refuses because the base moved, as the queue tests the head on the latest base. For the same reason, CI's pass on the head is enough to skip `/claude merge`'s own first gate, whatever base CI merged it with. Agents asked to merge add the label too.

**A fork's change to `.github/` stays out of the queue.** A batch runs from a branch of this repository, where a `pull_request` workflow can read the repository's secrets. A fork's own pull request can't, which ADR 0130 relies on. So the queue's conditions refuse a fork's pull request that changes anything under `.github/`. A maintainer merges such a pull request by hand, once its changes there have been read.

**The batches run only what the queue waits for.** `platforms.yml` (advisory, ADR 0139) and groma skip `mergify/merge-queue/` branches. `ci.yml`'s rust-cache restores on them but saves nothing, as a batch's ref is never built again, and its entries would only push `main`'s out of the cache.

## Consequences
- Ready pull requests merge at about one gate per batch of up to five, with three batches in flight, rather than one gate per pull request with re-gates after each merge.
- Each pull request is gated twice in CI: on its own pull request, then in its batch. Runners cost nothing on a public repository.
- A flaky failure, such as a budget over its runner limit (ADR 0126), fails a whole batch and starts a split. If that happens often, `Gate (perf)` can leave the queue's `merge_conditions`, or `max_checks_retries` can retry a failed batch once.
- Mergify's app can write to the repository's contents, workflows and pull requests. That's more than the merge queue needs, and the price of using a hosted queue on a repository that belongs to a person. Moving the repository to an organization would allow GitHub's own queue instead.
- A merge by hand still works and resets the queue, which then tests its batches again on the new `main`. Requiring the four `Gate (…)` checks in the `main-protect` ruleset keeps a merge by hand from skipping the gate.
- Mergify checks `.mergify.yml` on every pull request that changes it, and `mergify config validate` (the `mergify-cli` package) checks it against Mergify's schema locally.
