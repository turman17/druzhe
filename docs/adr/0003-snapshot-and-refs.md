# 0003: Snapshot and ref design ported from agent-browser

Date: 2026-12-01 · Status: accepted

## Context
Token cost is the main pain point. agent-browser (Apache-2.0) has the most efficient proven design: an AX tree plus a cursor-interactive scan,
durable `@eN` refs per document, staged maps, scoping, and line diffs.

## Decision
Port that design into `crates/page`, with attribution in a NOTICE file and on the changed files. Don't copy its bundled
axe-core (MPL-2.0). Clicks use content quads plus a hit-test and refuse covered targets.

## Consequences
We get a proven format quickly. We own the port and must track upstream fixes by hand.
