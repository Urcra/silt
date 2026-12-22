# Rust client for local automation

Use `silt-client` from a trusted process under the daemon user's account. Supply an explicit socket or Silt data directory in services and tests. The default endpoint follows Silt's platform discovery. Connecting never starts a daemon. The standalone [observer](examples/inspect/src/main.rs) subscribes before taking its first snapshot.

## Release requirements

| Priority | Requirement | Acceptance criterion |
| --- | --- | --- |
| Critical | Durable, idempotent operation receipts | Drop the reply to a create or prompt and reconnect with the same operation ID. Identical input may recover the receipt but must never create a second thread or deliver a second repair. Conflicting input must be rejected. An unfinished reservation may remain unknown after a crash. |
| Critical | Dispatch binding before the first tool call | Even when the prompt receipt is delayed, the first MCP call that can act on an assignment must carry authenticated context matching the persisted workspace, thread, public run and dispatch IDs. The receiver must hold or reject a call it cannot verify. |
| High | Explicit delivery outcomes | Distinguish known acceptance, rejection before acceptance and unknown delivery. Only a confirmed pre-delivery refusal that permits an alternative under workspace policy is eligible for provider fallback. An owner wait, operation conflict or unknown outcome requires reconciliation or owner action. |
| High | Event stream recovery | Disconnect the observer, change thread state and reconnect. The scheduler must resubscribe before reading a fresh authoritative snapshot and recover the change even if its event was lost. Duplicate events must be harmless. |
| Medium | Separate provider allowance, token usage and context occupancy | A consumer can read provider windows for the thread’s sign-in, cumulative thread and family accounting, and current context occupancy and capacity independently. Missing context stays unknown, and unpriced tokens remain visible. |

The SDK uses the existing same-user daemon socket. MCP caller authentication and disclosure are independently reviewable. The joint acceptance test must exercise a real first tool call while the SDK reply is withheld. The SDK's lost-reply test verifies receipt recovery and live dispatch lookup. First-call ordering still needs the MCP integration test.

## Connect from Rust

In an external Cargo project, set the dependency to the repository and the full commit containing the SDK. Replace the revision placeholder with the tested SHA.

```toml
[dependencies]
silt-client = { git = "https://github.com/Urcra/silt", rev = "<full commit SHA>" }
```

| Operation | Baseline daemon (09e01b14) | Automation v1 |
| --- | --- | --- |
| Discover agents, inspect threads, change labels, settle, reopen and stop | Available | Available |
| Find every exact workspace and label match, including settled threads | Available | Available |
| Subscribe to thread changes, update subscriptions and read an authoritative snapshot | Available | Available |
| Provider allowance windows and thread/family token and cost accounting | Available | Available |
| Public run ID, model and context occupancy in status | Unknown | Optional |
| Recoverable unprompted creation and attributed delivery | Unsupported | Available |

Persist a new operation UUID and its exact input before calling `Client::execute`. For a create, persist the returned canonical thread ID before dispatching work. Allocate a dispatch UUID per assignment and reuse it for reminders within that run. Use a fresh operation UUID for each reminder. The daemon checks the workspace policy and records the binding before submitting the prompt. A receipt records acceptance by Silt. Inspect status and the application's completion evidence to determine the objective's outcome.

After a timeout, cancelled future or dropped connection, use `reconcile` with the original operation UUID. Identical replay returns the stored result. A conflicting payload returns `Conflict`. A crash between reservation and receipt storage can leave `Unknown` indefinitely. Hold that assignment for reconciliation. A label match can recover a thread but cannot confirm prompt delivery. A rejected create can include a thread ID if placement succeeded.

`dispatch` returns the active thread and public run for a dispatch. Verify authenticated caller context from the separate MCP extension against that binding and the assignment record before acting. Hold calls without trusted attribution. Run tokens are private to the daemon.

Each request has a deadline. Dropping an observer closes its local subscription. On stream loss, overflow or reconnect, call `observe` again for a new subscription and snapshot. Events can repeat. Owner waits, queued work, idle agents and settled threads have distinct status fields.

Provider allowances use arbitrary named windows with percentages, optional reset times, read time, recorded fallback and unavailability. Pass the thread ID for its sign-in context. Use the read time for your application's freshness policy. Thread usage exposes per-model price sources, unpriced tokens and separate family totals. A partially priced cost covers only priced usage. Context occupancy and capacity are optional values in status. Cache-read tokens measure token volume, not a count of cache hits.

## Deliver a stored assignment

The caller persists the canonical thread ID and both UUIDs before entering this function. On restart it reads the receipt for the same operation. `Unknown` leaves the assignment pending for an operator or later reconciliation.

```rust
use silt_client::{Client, Error, automation::{Outcome, Uuid}};

async fn deliver(
    client: &Client,
    thread: &str,
    dispatch: Uuid,
    operation: Uuid,
    brief: &str,
) -> Result<Outcome, Error> {
    let receipt = client.prompt(thread, dispatch, operation, brief).await?;
    if matches!(receipt.result, Outcome::Unknown) {
        return Ok(client.reconcile(operation).await?.result);
    }
    Ok(receipt.result)
}
```

The local protocol additions are `automation_version`, `automation_execute`, `automation_receipt` and `automation_binding`. Version 1 accepts tagged create and prompt operations. Baseline clients keep their existing CLI behavior. A trusted receiver compares the full binding tuple (`workspace_id`, `thread_id`, `run_id`, `dispatch_id`) to the independently authenticated tool-call context. The caller-context handoff owns disclosure and the per-dispatch proxy credential.
