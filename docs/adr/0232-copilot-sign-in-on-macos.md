# 0232: Choosing a sandboxed Copilot sign-in on macOS

- Status: accepted
- Date: 2026-12-18

## Context

Copilot can save a GitHub sign-in in Keychain without giving Silt permission to read it. Looking it up while starting a sandbox can prompt for a password before the person has chosen an account. Changing `COPILOT_HOME` doesn't give Copilot a separate Keychain identity.

## Decision

For a Copilot thread using Seatbelt and the gateway without a configured model token, show a choice before launching ACP. Look for account metadata without opening Keychain. Read the item only after the person chooses reuse or completes Copilot's device login on the Mac. Offer a fine-grained token as a third option that needs neither.

Take the choice on the authenticated local web API, not over sync, the daemon socket or a paired phone. Pass a session token directly to the run's gateway. Keep the existing Copilot host and path restrictions and give the agent only a placeholder.

## Consequences

Stopping the agent drops the gateway. A new run needs a new choice. Device login can change the Mac's shared Copilot sign-in. Ending a run neither removes that sign-in nor revokes a personal access token.
