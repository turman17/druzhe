# browser-agent

<!-- Read by every agent on every turn: keep it ≤60 lines and concrete.
     Add a line only after an agent made a real mistake. Details go to docs/. -->

## What and why
Open-source, model-agnostic browser agent with a Rust core that does real web tasks in the user's own
logged-in Chrome. Two ways to run: as an MCP server/plugin inside Claude, Codex, ChatGPT or Gemini (the
host model is the brain, on the user's existing subscription), or standalone with the user's own API keys
and per-step model routing. Successful runs are saved as flows and replayed with zero LLM calls. Main
constraints: cheaper and faster than Claude in Chrome, and never act irreversibly without confirmation.

## Map
- Not built yet. Plan in `docs/plans/`, research in `docs/research.md`.

## Commands
- Install: `cargo build` (Rust stable; extension sideloaded from `extension/`)
- Dev daemon: TBD by the plan (in a worktree, use the PORT in `.worktree`)
- Fast checks (lint + types + unit): `scripts/verify.sh`
- Full / E2E tests: TBD by the plan (needs a real Chrome)

## Rules
- Run `scripts/verify.sh` before saying done.
- Secrets live only in `.env*`; add new names to `.env.example` without values.

## Gotchas
- Each worktree builds its own `target/` (~11 GB); `wt rm` merged worktrees promptly or the disk fills and builds fail with os error 28.
- macOS: `touch target/.metadata_never_index` in each worktree, or Spotlight indexes the build output at full CPU. With several builders running, use `CARGO_BUILD_JOBS=6`.

## Docs
Specs `docs/specs/` · Plans `docs/plans/` · Decisions `docs/adr/` · Solved problems `docs/solutions/` · Agents and models `docs/agents.md`
