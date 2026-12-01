# Research: open, model-agnostic browser agent (2026-12-01)

Gathered with fetchira by four parallel research agents. Many sources are vendor/SEO blogs;
items marked (unverified) were not confirmed against primary sources.

## Verdict
No project combines: per-step cost-based model routing + local zero-LLM replay of known flows +
control of the user's real logged-in Chrome + first-class safety gates, in a native (Rust) core.
Each piece exists separately, so the job is integration, not invention.

## Commercial landscape (consolidating)
- OpenAI: Operator ended Aug 2025; ChatGPT Atlas shut down 2026-08-09
  (https://help.openai.com/en/articles/12628199-chatgpt-atlas).
- Google: Project Mariner shut down 2026-05-04, folded into Gemini Agent / Chrome "auto browse"
  (https://techspot.com/news/112334-project-mariner-dead-but-google-browser-controlling-ai.html).
- Perplexity Comet: agent "Control Browser" reportedly removed; privacy class action
  (https://thenextweb.com/news/perplexity-comet-privacy-class-action-amazon-lawsuit).
- Survivors: Claude in Chrome (paid plans, Claude-only), Manus Browser Operator (credits),
  Opera Neon ($19.90/mo), Dia (copilot, not autonomous), Fellou (~$2.4/task).
- Pattern: vendor-locked models, $20-200/mo, products get sunset.

## Open source (GitHub stars, 2026-12-01)
| Project | Stars | Lang / license | Notes |
|---|---|---|---|
| browser-use | 122.5k | Python, MIT | Most popular; CLI + Claude Code skill; can use your Chrome |
| Chrome DevTools MCP | 60.1k | TS, Apache | `--autoConnect` to live Chrome (144+); debugging focus |
| agent-browser (Vercel) | 55.0k | Rust, Apache-2.0 | Most token-efficient; CLI only, no agent loop, no cache/routing |
| Playwright MCP | 40.4k | TS, Apache | `--extension` mode reuses profile; token bloat, connect-tab bugs |
| Stagehand | 26.2k | TS, MIT | Per-action cache, but managed server-side by Browserbase |
| Skyvern | 23.6k | Python, AGPL | Vision-based, form-focused; cached generated code; AGPL |
| BrowserOS | 14.6k | Chromium fork, AGPL | Very active |
| Nanobrowser | 14.4k | TS extension, Apache | Closest OSS analog to Claude in Chrome; BYO key |

## User pain points (ranked)
1. Token cost. Claude in Chrome screenshots are re-sent every turn: 17% of a Max plan in 5 trivial turns
   (https://github.com/anthropics/claude-code/issues/27869). Main driver is re-sending the growing
   conversation per round trip, not snapshot size
   (https://dev.to/tthanh2k6/i-benchmarked-four-browser-mcp-stacks-with-claude-code-and-mine-lost-on-cost-first-2d8g).
   => Fewer LLM round trips matter more than smaller snapshots.
2. Slow and flaky. Comet: 2 min to unsubscribe vs 30 s by hand
   (https://theverge.com/tech/837287/ai-browsers-comet-chatgpt-atlas-edge-copilot-chrome-gemini).
3. Prompt injection. OpenAI: "unlikely to ever be fully solved"
   (https://techcrunch.com/2025/12/22/openai-says-ai-browsers-may-always-be-vulnerable-to-prompt-injection-attacks).
   28.5-93.1% attack success across 15 products (https://arxiv.org/html/2605.05509v2).
4. Babysitting / over-asking for approval.
5. Bot detection on job forms (Greenhouse invisible score, Workday/Ashby bot scoring) (unverified rates).

## Niches
- Publishing where no API exists: Medium (no new tokens), Substack (no official API), LinkedIn long-form.
  X API costs $0.20/post with a link.
- Job applications: LazyApply 2.1/5 on Trustpilot (wrong fields, visa defaulting to "yes").
  Opportunity: review-before-submit on employer ATS (Greenhouse, Lever), skip LinkedIn.
- Platform risk: LinkedIn User Agreement 8.2 (from 2025-11-03) bans automated posting; X developer
  guidelines ban browser automation. Workday/Medium ToS (unverified).

## Technical findings
- Snapshots: interactive-only a11y snapshot with refs (`@e1`) is table stakes. agent-browser: 288 tokens
  vs ~1,500 for Playwright on an 11-step task
  (https://agentspulse.github.io/tutorials/vercel-agent-browser-vs-playwright). Huge pages stay
  expensive (Wikipedia ~40k even interactive-only) => scope snapshots, use text reads, send diffs.
- Caching: Stagehand caches per action, keyed by method+URL+DOM hash; any text change misses
  (https://browserbase.com/blog/stagehand-caching). Better: store flows as steps with a semantic
  locator (role, name, nearby text, URL pattern) + postcondition; replay with zero LLM; on failed
  postcondition escalate that one step, then patch the flow.
- Routing: no shipped browser agent routes per step by cost (research only: WebRouter, REFLEX —
  arXiv IDs unverified). Cheap models are weak at planning: Gemini Flash + a11y ~35% on
  Online-Mind2Web vs ~90% for top models. => strong model plans/recovers, cheap model executes
  single well-specified actions, a cheap verifier checks postconditions.
- Chrome attach: since Chrome 136 `--remote-debugging-port` is ignored on the default profile
  (https://developer.chrome.com/blog/remote-debugging-port). Chrome 144+ has a user toggle at
  `chrome://inspect/#remote-debugging` (https://developer.chrome.com/docs/devtools/agents/use-cases/auto-connect).
  Extension path (`chrome.debugger`) always shows the "debugging this browser" infobar; Web Store
  approval for `debugger` uncertain => plan for sideload. Support both paths.
- Rust: agent-browser is Apache-2.0 (reuse snapshot/ref ideas). chromiumoxide logs parse errors on new
  Chrome; a thin own CDP layer (serde, only needed domains) is reasonable. LLM crates: `genai` (lighter)
  or `rig-core` (breaking releases). A thin own provider trait may be enough.
- Security: treat page text as data; injection classifier on snapshots; action gate for
  submit/publish/pay/send; per-task origin allowlist; authenticate the daemon<->extension relay.
  Replay path runs no LLM on page content, so it is injection-free.

## Positioning
"An open agent for your own Chrome, any model. It replays known flows for free, calls a model only
when something breaks, and asks before anything irreversible." Measure tokens and $ per task vs
Claude in Chrome — that number is the pitch.

---
# Deep dives (2026-12-01, step 1 of brief)

## fetchira: reuse and style (`~/Documents/Github/fetchira`)
- Single package (lib + bin), edition 2021, Apache-2.0, not published (release-plz git_only, cargo-dist
  0.32 with Homebrew, 4 macOS/Linux targets, npm and Docker publishing).
- Deps worth matching: rmcp 1.8 (server, client, macros, stdio + streamable-HTTP), tokio 1,
  reqwest 0.13, tokio-tungstenite 0.27, sqlx 0.9 (sqlite), serde/schemars 1.0, toml, dotenvy,
  thiserror 2 + anyhow, tracing, axum 0.8, wiremock 0.6 for tests. No clap (hand-rolled CLI); use clap
  derive here.
- MCP: rmcp macros (`#[tool_router]`, `#[tool(...)]`, `#[tool_handler]`), args are serde+schemars
  structs with doc comments as descriptions. stdio (`serve`) and HTTP (`serve-http`, `/mcp`).
- Config: TOML in `$FETCHIRA_HOME` or `~/.config/fetchira`; `api_key = "env:VAR"` indirection; .env via
  dotenvy; aes-gcm encrypted `enc:` secrets in hosted mode.
- Routing: `enum ProviderKind` + `enum Capability`, per-account buckets, priority order, failover on typed
  errors (RateLimit, QuotaExceeded, Provider), usage/quota in sqlite. Mirror the shape for LLM routing
  but use a real `trait LlmProvider`; router.rs itself is too search-specific to copy.
- CDP: raw CDP over tokio-tungstenite in `src/providers/chatgpt_browser.rs`/`grok_browser.rs` (spawn
  Chrome, `cmd(ws, "Page.navigate", json!)`, 20 s timeout). No CDP crate. Plumbing is reusable but not
  extracted. The `browser` MCP tool is only fetch via remote BaaS providers (no automation).
- Integration: call fetchira as an **MCP client over stdio** (`fetchira serve`) with rmcp `client`;
  CLI subprocess as fallback. Lib dependency is heavy (sqlx, wreq, axum, webauthn) and version-locks.
- Style: one `thiserror` enum + `Result<T>` alias in `error.rs`; anyhow only in bin/CLI; flat modules;
  no `unwrap`/`expect` in prod paths; no lock guard across `.await`; strip secrets from errors; inline
  `#[cfg(test)]` + `tests/` integration; CI = `fmt --check`, `clippy --all-targets -D warnings`,
  `test --locked`. Conventional Commits, comments explain why only.

## Rust crates (crates.io, 2026-12-01)
- CDP: chromiumoxide 0.9.1 (last release 2026-02-25, slow cadence); `chromiumoxide_cdp` 0.9.1 = types
  only; headless_chrome 1.0.22 is sync/threaded (poor tokio fit); forks chromey / spider_chrome ship
  fresh bindings. => **Own thin CDP layer** on tokio-tungstenite: `{id, method, params, sessionId}`,
  events kept as `serde_json::Value` so unknown events are ignored; optionally `chromiumoxide_cdp` for
  typed params of the ~20 commands used (protocol snapshot is Feb 2026). Matches fetchira's raw CDP.
- LLM: genai 0.7.6 (active, pre-1.0, breaking minors), rig-core 0.47.1 (heavy framework),
  async-openai 0.43 (OpenAI-compatible only), llm 1.3.8 (low use). Tool calling / streaming /
  `cache_control` / cache usage fields per crate (unverified). => **Own `trait LlmProvider`** over
  reqwest + SSE with three wire formats: Anthropic Messages, OpenAI-compatible (OpenAI, OpenRouter,
  Ollama), Gemini. Exact control of cache breakpoints and usage accounting, which the cost pitch needs.
- MCP: rmcp 3.12.0 (official SDK, 2026-11-26). Note fetchira pins rmcp 1.8, so the macro API may
  differ; check docs.rs for 3.x feature names (unverified).
- SQLite: rusqlite 0.43 (bundled) via a dedicated thread is lighter; fetchira uses sqlx 0.9. Either works;
  pick one in an ADR.
- Other: axum `ws` (relay + MCP HTTP on one server), clap derive, keyring 4.2 (major bump, explicit
  backend features), token cost from response `usage` fields; Anthropic `count_tokens` for preflight;
  tiktoken-rs only approximate for non-OpenAI.

## Stagehand caching and self-heal (source files moved/404; from docs, commits, PRs)
- act() local cache (`cacheDir`): key = sha256 `{instruction trimmed, url, variableKeys}` (keys, not
  values); value = JSON file `{version, instruction, url, variableKeys, actions[]}` with xpath, method,
  args and `%var%` placeholders. No DOM hash locally. Commit 282a03c, PR #1809,
  https://docs.stagehand.dev/v3/best-practices/caching
- agent() cache: key = instruction + start URL + options + `configSignature`; value = typed `steps[]`
  (act, fillForm, goto, scroll, wait, navback, keys); extract/screenshot skipped on replay (commit 638efc7).
  extract() is never cached (unverified for v4).
- Browserbase server cache: key adds the a11y tree, so any page change misses; `selector` scoping narrows it.
- Self-heal (`selfHeal: true`): a failing cached action is re-resolved by the LLM for that step only, then
  the entry is rewritten (`refreshCacheEntry`, `refreshAgentCacheEntry`).
- No postconditions: "no exception" = success (unverified). A wrong click passes as a hit.
- Avoid: key on raw instruction text (rewording misses), exact URL, config in key, whole-tree hash,
  xpath-only locators, no postcondition.
- Copy: `%var%` placeholders, per-step heal + in-place rewrite, versioned plain-JSON entries
  (git-committable), scoped snapshots.
- => Ours: key flows by stable flow ID + URL pattern (origin + path template); several locators per step
  (role+name, label, text, css, xpath) + a postcondition; export flows as JSON.
- Skyvern: generates Python scripts per workflow block (`run_signature`), AI fallback regenerates the block
  (https://skyvern.com/docs/developers/features/code-caching). browser-use workflow-use: workflow file with
  semantic steps, agent fallback "updates the workflow" but self-heal weak (issue #146, fallback commented out).

## Chrome attach
- **Auto-connect (Chrome 144+)**: user enables `chrome://inspect/#remote-debugging` once (persists); every
  client connection gets an Allow dialog and an "automated test software" banner. Client reads
  `<userDataDir>/DevToolsActivePort` (line 1 port, line 2 browser ws path) and connects to
  `ws://127.0.0.1:<port><path>` (chrome-devtools-mcp `src/BrowserManager.ts`). Default dirs (unverified):
  macOS `~/Library/Application Support/Google/Chrome`, Linux `~/.config/google-chrome`, Windows
  `%LOCALAPPDATA%\Google\Chrome\User Data`. Whether Allow is remembered is unverified. One report of
  breakage on Chrome 150 (no DevToolsActivePort; chrome-devtools-mcp issue #2283).
- **Chrome 136+**: `--remote-debugging-port/pipe` ignored on the default data dir; needs a separate
  `--user-data-dir` (not logged in). Fine for tests/CI, not for "your own Chrome".
- **MV3 `chrome.debugger`** (https://developer.chrome.com/docs/extensions/reference/api/debugger):
  `"debugger"` permission; debuggee `{tabId|targetId}`. Allowed domains include Accessibility, DOM,
  DOMSnapshot, Input, Page, Runtime, Network, Fetch, Emulation, Target (limits on Target commands
  unverified); **no Browser domain**. Since Chrome 125 flat sessions: `Target.setAutoAttach{flatten:true,
  filter:[{type:"iframe"}]}`, then `sendCommand({...debuggee, sessionId})`; auto-attach not recursive.
  Infobar always shown. SW lifetime: WebSocket traffic resets idle timer (116+), active debugger sessions
  keep the worker alive (118+). Web Store: `debugger` gets extra review (unverified) => sideload first.
- **Relays**: Playwright MCP `--extension` (`cdpRelay.ts`): WS relay, Playwright on `/cdp/<uuid>`,
  extension on its own endpoint, synthetic session ids, one CDP client at a time, optional token.
  Browser MCP: loopback ports, `WS /extension` + `WS /cdp?token=`, Host check, fakes `Browser.*`/`Target.*`,
  6-digit pairing code, key in `~/.browsermcp/identity.json` (0600).
- **Relay auth design**: bind 127.0.0.1; validate Host (DNS rebinding); require
  `Origin: chrome-extension://<ID>` on `/extension`; first-time pairing with a code shown in both
  extension and CLI; random token stored 0600 (daemon) and in `chrome.storage` (extension), required on
  every connect. Origin is forgeable by local processes, so the token is the real secret.
- => The daemon needs a **transport abstraction** (`CdpTransport`: direct WS vs extension relay) that
  hides the missing Browser domain and per-tab session ids from the layers above.

## agent-browser internals (v0.45.0, https://github.com/vercel-labs/agent-browser, `cli/src/native/`)
- License Apache-2.0: vendoring OK with LICENSE + notices kept and changed files marked. Do NOT copy
  `native/a11y/` (bundles axe-core, MPL-2.0, unverified).
- Snapshot (`snapshot.rs`, `element.rs`): `Accessibility.getFullAXTree` (one call, parsed from raw text)
  + `Page.getFrameTree` loaderId before/after to detect mid-snapshot navigation. No DOMSnapshot. Extra JS
  "cursor-interactive" scan (cursor:pointer, onclick, tabindex, contenteditable, walks open shadow roots)
  -> `DOM.describeNode` for backend ids.
- Interactive roles: button, link, textbox, checkbox, radio, combobox, listbox, menuitem*, option,
  searchbox, slider, spinbutton, switch, tab, treeitem, Iframe (+ cells; named landmarks only in full tree).
- Line format: `- role "name" [level=N, checked=.., expanded=.., disabled, required, ref=eN] hint=".."`
  `: value`; `-i` prints only ref'd nodes, flattening ancestors. Refs accepted as `@e1|ref=e1|e1`.
- RefMap: `{backend_node_id, role, name, nth, selector, frame_id, (session, loaderId)}`. Refs durable
  while the document lives, monotonic ids never recycled; stale ref => explicit error; missing node =>
  fallback to unique role+name match. New map is staged so a failed snapshot keeps old refs.
- Scoping `-s <css>` (subtree via `DOM.describeNode depth:-1 pierce:true`), `-d` depth, `-c` compact;
  iframes inlined to 4 levels. Diffs via `similar` crate; MCP returns full/unchanged/line-delta.
- Click: `DOM.getContentQuads` center of largest quad -> hit-test `DOM.getNodeForLocation`; refuses if
  covered ("intercepted by <x>"). OOPIFs get their own session; same-process frames via isolated world.
  fill/type internals unverified.
- Daemon: sync CLI auto-spawns daemon; JSON over Unix socket `<dir>/<session>.sock` (TCP + `.port` on
  Windows); `{id, action, ...}` -> `{success, data, error, code, warning}`; one daemon per session;
  1 h idle timeout; also an MCP server (`cli/src/mcp.rs`). Attach `--cdp`, `--auto-connect`
  (DevToolsActivePort, then probe 9222). **Own CDP layer** (`native/cdp/client.rs`, generated types from
  protocol JSON). Deps: tokio-tungstenite 0.24, reqwest, similar, sha2, aes-gcm, async-trait.
- Token tricks: merge StaticText, drop names duplicating parent, collapse generic wrappers, hints only
  for empty/duplicate names, `--max-output` truncation.

## Step-1 conclusions feeding the plan
1. Own thin CDP layer (fetchira and agent-browser both do this) behind a `CdpTransport` trait: direct WS
   (auto-connect) and extension relay.
2. Snapshot = agent-browser's design (AX tree + cursor scan, durable per-document refs, staged maps,
   scoping, line diffs). Port with attribution rather than depend on the CLI.
3. Flow store keyed by flow ID + URL pattern; steps hold multi-locators + postconditions + `%var%`
   placeholders; per-step heal with in-place rewrite (improves on Stagehand).
4. Own `LlmProvider` trait, three wire formats, exact usage/cache accounting for the cost benchmark.
5. MCP via rmcp (server for clients, client for fetchira over stdio).
6. Open questions for ADRs: sqlx vs rusqlite; rmcp 3.x vs fetchira's 1.8; workspace split vs single crate.
