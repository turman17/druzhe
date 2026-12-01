# 0004: Flows with multi-locators and postconditions, stored in SQLite

Date: 2026-12-01 · Status: accepted

## Context
Stagehand keys its cache on instruction text and exact URL, stores only xpaths and has no postconditions.
So rewording or a changed URL causes a miss, and a wrong click still counts as a success.

## Decision
- A flow is keyed by its name and URL patterns (origin + path template).
- Each step stores:
  - an action
  - several locators (role+name, label, nearby text, css, xpath)
  - `%var%` params
  - a postcondition (URL pattern, element present or absent, text or value)
- Replay makes no LLM calls.
- When a postcondition fails, only that step is healed (escalated in standalone mode, handed to the host in host mode), and the flow is patched in place.
- Storage is SQLite via sqlx, matching fetchira, with JSON export.

## Consequences
Replay is cheap and injection-free. Writing good postconditions is the hard part; the recorder derives them from snapshot diffs.
