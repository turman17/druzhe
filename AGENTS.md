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
- `crates/core`: shared types (refs, actions, flows, snapshots), `Browser` and `Confirm` traits, relay message types.
- `crates/cdp`: CDP client behind `CdpTransport` (direct WebSocket), Chrome discovery and launch.
- `crates/page`: accessibility snapshots with durable refs, actions, text read, diffs, activity overlay.
- `crates/relay`: daemon side of the extension relay (CDP over `chrome.debugger`, carried by the native-messaging bridge on the 0600 socket).
- `crates/llm`: standalone providers (Anthropic, OpenAI-compatible, Gemini), streaming, usage, pricing.
- `crates/guard`: the one `Guarded` browser: allowlist, irreversible classifier, confirmations, vault, audit.
- `crates/flow`: SQLite flow store, zero-LLM replay, heals.
- `crates/agent`: standalone agent: planner, executor, verifier, tier routing, recording.
- `crates/cli`: the `druzhe` binary (package `bagent`): daemon, socket API, CLI, `mcp.rs` (MCP host), `ui.rs` (dashboard).
- `extension/`: MV3 extension in TypeScript, the Chrome side of the relay (`connectNative`, no pairing).
- `webui/`: dashboard frontend; `tools/build_webui.js` builds `webui/dist`, which the CLI embeds.
- `fixtures/`: offline test sites and an upload file, served by `scripts/e2e.sh`.
- Local working notes (plans, specs, reviews) live in `docs/plans/`, `docs/specs/`, `docs/reviews/`; they are gitignored.

## Commands
- Install: `cargo install --path crates/cli --locked` (binary `druzhe`). Extension: `npm --prefix extension ci && npm --prefix extension run build`, then `druzhe setup` (installs the native host manifest) and load `extension/dist` unpacked.
- Daemon: `druzhe daemon` (foreground). Dashboard: `druzhe ui --port 3100` (the PORT in `.worktree`); it runs its own daemon, so `druzhe stop` a running one first.
- Fast checks (fmt, clippy `-D warnings`, unit, webui and extension tests): `scripts/verify.sh`
- E2E (needs Chrome: `CHROME_PATH`, else Chrome for Testing into `.cache/`): `scripts/e2e.sh`. `HOST_E2E=1` also runs a headless `claude -p` host with `druzhe` on PATH; it spends subscription tokens and writes `docs/bench/<date>-host.md`.
- Fixture goldens, rewritten only on purpose (review the diff): `UPDATE_FIXTURES=1 cargo test -p bagent-page --test chrome -- --ignored record_fixtures`

## Rules
- Run `scripts/verify.sh` before saying done.
- Secrets live only in `.env*`; add new names to `.env.example` without values.

## Gotchas
- Worktrees share the main checkout's `target/` through `../browser-agent.worktrees/.cargo/config.toml` (written by `wt new`), and dev builds keep only line tables. A worktree with its own `target/` means that file is missing; without it the disk fills (os error 28).
- macOS: `touch target/.metadata_never_index` in the main checkout, or Spotlight indexes the build output at full CPU. Builds use 4 jobs (`.cargo/config.toml`); run at most one Rust builder at a time, and `nice -n 15` long builds.

## Docs
Decisions `docs/adr/` · Solved problems `docs/solutions/` · Benchmarks `docs/bench/` · Local, gitignored: specs `docs/specs/`, plans `docs/plans/`, models `docs/agents.md`
