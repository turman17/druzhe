# 0009: One Guarded path, fail-closed classification

Date: 2026-12-02 · Status: accepted

## Context
Review waves 2 and 3 found the same kind of bug in several places. Each entry point (CLI, MCP,
dashboard, standalone agent, flow replay) had its own checks around the browser, so one path could
skip a rule that another enforced: the allowlist, the vault, the confirmation. The classifier also
judged what a step said about itself (the name a caller wrote) rather than the element the page had at
act time. When it could not tell, for example an unnamed ref or unknown focus, it let the action run
without asking.

## Decision
- Every action goes through one `Guarded` (`crates/guard/src/guarded.rs`), built by `Guard::wrap`. The
  CLI, MCP and dashboard get it from `Service::guarded`. The standalone agent wraps its browser with the
  same `Guard`, and flow replay runs on a browser that `Guard::wrap` returns.
- Irreversibility is judged on the live element: `live_reason` on `Browser::describe` for the target,
  and on the focused element for key presses (`crates/guard/src/classify.rs`).
- Fail closed. An element that cannot be described, has no accessible name, or sits under unknown focus
  asks for confirmation. Irreversible actions ask unless the replayer just got a confirmation through
  `Confirm for Guarded`.
- Only a human approves. The model has no tool for it.

## Consequences
- A new entry point gets every rule by calling `wrap`, and the rules are tested in one place.
- Some safe actions now ask: an unnamed button, or Enter in a form field. Users see more prompts.
- The word and phrase lists in `classify.rs` cover English and several European languages. A new
  locale needs its own tests before it is trusted.
- If a host needs a new way to confirm, add a `Confirm` implementation. Do not add a second path around
  `Guarded`.
