# 0221: Thread labels for origin and filtering

- Status: accepted
- Date: 2026-12-15
- Amends: [ADR 0011](0011-history-tools-search-and-web-ui.md) (search filters), [ADR 0135](0135-a-threads-header-holds-its-title-and-actions.md) (thread header metadata), [ADR 0189](0189-an-unchanged-thread-listing-is-not-built-again.md) (cached thread summaries), [ADR 0191](0191-search-places-hits-from-the-index-and-digests.md) (search digests)
- Builds on: [ADR 0003](0003-wire-format.md), [ADR 0176](0176-a-search-holds-no-side.md)

## Context

When timers and services start threads automatically, a user's thread list mixes hand-started threads with watcher, triage, and health-review threads. Both people and agents need structured metadata on threads:
- A person on a laptop or phone wants to see where a thread came from (e.g. `origin=nuc-triage`, `key=storage`) and filter the list by label.
- A health-review agent needs to find every watcher thread since its last review (`origin=nuc-watcher`, `since=<date>`) without inventing a full-text keyword.

Titles (`ConvOp::Title`) are free-form display text and brittle to parse. Per-person state (`ThreadState`, ADR 0024) belongs to one user rather than the thread itself, so it would not travel with shared threads or into server search digests.

## Decision

**Model labels as generic key-value pairs recorded in the thread's log.**

- **Format and limits:** a label is `key=value` where `key` matches `[a-z0-9][a-z0-9._-]{0,31}` and `value` is non-empty UTF-8 up to 64 bytes with no commas, whitespace, or control characters. A thread holds at most 16 labels, stored as a sorted `BTreeMap<String, String>`. No special-case label keys are built in; users and scripts choose whatever keys fit their workflow.
- **Log representation (`silt-log`):** add `ConvOp::Label { key: String, value: Option<String> }` (`None` removes a label). `Family::project` applies labels by LWW stamp per key, like `ConvOp::Title`.
  - Labels sync across devices and to the server with the family log and never touch the checkout.
  - **Forks do not inherit labels:** a fork starts with an empty label map unless the caller sets labels on the fork, so forking a `key=storage` triage thread does not collide with a service's deduplication key.
- **Storage, listing, and server index:**
  - `silt-daemon` folds `ConvOp::Label` into `ThreadFold` / `LoggedSummary` (stored inside `silt-store`'s `family_digests`, bumping `DIGEST_FORMAT`) so listing and label filtering never load families into memory (ADR 0176, ADR 0189).
  - `silt-server` folds `ConvOp::Label` into `index::ThreadDigest` (bumping `DIGEST_VERSION`) and includes `labels: BTreeMap<String, String>` in `ThreadSummary` and `SearchHit`.
  - Adding `ConvOp::Label` and label fields on `SearchQuery` / `ThreadSummary` bumps `silt_proto::PROTOCOL` from `32` to `33`.
- **CLI & MCP query surface:**
  - `silt thread new --label key=value` (repeatable) and `silt thread label <thread> key=value [--remove key]`.
  - `silt log --label key=value` (repeatable, AND semantics; `--label key` matches any value for `key`), `--since <date|duration>`, `--unsettled`, and `--json`.
  - `silt search` and `silt_thread_search` accept `labels: Vec<String>` (`key=value` or `key`) and `since` / `until`. When at least one filter is provided, `query` may be empty—returning matching threads newest-first.
- **Web UI (both `/api` and `/app/api`):**
  - Thread rows in `ThreadList` and the thread header (ADR 0135) display compact label chips.
  - `ThreadList` adds a label filter control working on desktop and phone widths.

## Consequences

- **Protocol bump (`PROTOCOL = 33`):** every machine and the server must upgrade together.
- **Zero-load filtering:** folding labels into cached digests (`family_digests` on the daemon, `ThreadDigest` on the server) preserves ADR 0176 and ADR 0189 performance budgets—listing or filtering by label does not load families.
- **Clean deduplication for scripts:** combining `silt log --label origin=nuc-triage --label key=storage --unsettled --json` (or `silt_thread_search`) lets scripts find open threads without external state files.
- **Audit trail:** label additions and removals live in the thread's delta log.
