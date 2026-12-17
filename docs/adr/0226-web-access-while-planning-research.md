# 0226: Web access while planning research

- Status: accepted
- Date: 2026-12-16
- Amends: [ADR 0164](0164-deep-research.md) and [ADR 0219](0219-a-research-runs-threads-are-its-own-and-never-wait-unseen.md)

## Context
The planner was told not to browse because it shared the person's checkout. That left it guessing at current names, releases and terminology when deciding what to investigate.

## Decision
Selecting the web allows brief lookups before plan approval, including on revisions. Where Silt can sandbox the planner, it starts in a fresh chat with the public network of a web worker, the agent's tools and at most the configured search plugin. It gets the question but no checkout, parent conversation or past report metadata. Evidence collection and the Source Ledger still belong to workers. Without a sandbox, or without the web, planning stays local.

## Consequences
The planner may need a sandbox sign-in before the first plan. Its output can reflect untrusted web content. A local worker gets the person's original topic, not the planner's rewrite. Only reviewed sub-questions go to the checkout; for automatic web plans one local worker covers the original question if local evidence is needed. The writer and critic stay offline in the sandbox.
