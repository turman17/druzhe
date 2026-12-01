# 0008: Local web dashboard, served by the daemon

Date: 2026-12-01 · Status: accepted

## Context
Users need to watch runs, approve irreversible actions, manage flows and see costs. They need this without a desktop
app and without trusting the model to relay confirmations. fetchira already solves the same problem with `fetchira ui`.

## Decision
`bagent ui` serves an embedded web UI (rust-embed) from the daemon, following fetchira's pattern:
- loopback only, with a random token and Host checks, plus Origin checks on writes
- a JSON API with SSE for live updates
- a JSX frontend built to static assets by a node script

The UI's confirmation queue is one implementation of the `Confirm` trait.

## Consequences
- We get a second out-of-band confirmation channel that works with any MCP host.
- The frontend adds a node build step for contributors.
- Hosted or multi-user mode stays out of scope.
