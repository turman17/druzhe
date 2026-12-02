# Plan: multi-tab agent   branch: feat/tabs

## Context
The user wants Druzhe to handle open-ended tasks typed in Claude, Codex or Gemini (host mode, on
their subscription). Examples: "write an article and publish it on Hacker Noon", "check my Jira tasks
and tell me", "search what tasks I have in Notion". The agent opens and moves between tabs on its
own, reports findings, and asks before anything irreversible (publish, submit, send).

Today the whole stack drives **one** tab:
- `Service.conn` is a single `Conn` (crates/cli/src/service.rs:46-57, 176).
- Relay `Cdp`/`CdpEvent` frames carry no tab id (crates/relay/src/lib.rs:248-368).
- The extension keeps one `state.tabId` (extension/src/router.ts:21-23).
- The MCP host has no tab tools beyond `tabs`/`attach`.

Decisions from the user:
- Tasks are typed **only in the Claude/Codex/Gemini apps**. There is no side panel.
- The agent uses its **own tabs** (a "Druzhe" tab group) freely. It uses the user's tabs only if
  the user attaches them, or turns on "any tab" in settings.
- **Report, then the user picks:** for open-ended requests it gathers, reports and asks which
  items to start. Inside a task it works alone, and irreversible actions are still gated.

Also in scope: the popup bug where it stays stuck on "Connecting" when Chrome refuses the native
host (wrong extension id). The user hit this live.

Branch `feat/tabs` off `feat/ext-v2`.

## Design
- **Protocol** (contract, F):
  - `Cdp`, `CdpEvent`, `Detach` and `Detached` get `tab_id` (optional on the wire for one release).
  - New daemon → extension messages: `OpenTab{url, active}`, `CloseTab{tab_id}`, `ActivateTab{tab_id}`.
  - New extension → daemon messages: `Opened{tab_id}`, and `Policy{any_tab}` (sent after `welcome`
    and whenever it changes).
  - `TabInfo` gains `owner: "agent"|"user"|null`, `allowed: bool` and `group: bool`.
- **The extension enforces access**, so the model can't change it; the toggle lives in
  `chrome.storage`.
  - It may attach to tabs it opened (agent-owned, kept in the "Druzhe" group), tabs the user
    attached from the popup, or any tab when `any_tab` is on.
  - Anything else gets `error{"tab not allowed: ask the user to attach it in the Druzhe popup, or
    turn on Any tab"}`.
  - `CloseTab` is only allowed on agent-owned tabs.
  - `chrome.debugger` stays attached to several tabs at once. CDP is routed by `tab_id`.
- **Daemon** (crates/cli/src/service.rs):
  - `conn` becomes `tabs: HashMap<TabKey, Conn>` plus `current`, over one transport per source.
  - New `open_tab(url)`, `switch_tab(id)` and `close_tab(id)`. Each bumps `generation` (so stale
    refs are refused, as now) and applies the overlay to the tab.
  - The screencast `ConnSource` key includes the tab id (record.rs:172-190).
  - Extension mode uses a per-tab `CdpTransport` view of `ExtRelay` that filters events by `tab_id`.
  - Direct mode gets new helpers in `crates/cdp`: `Target.createTarget`, `Target.closeTarget` and
    `Target.activateTarget`. Agent-owned tabs are the ones it created; user tabs follow the same
    `any_tab` config flag (`[chrome] any_tab = false`).
  - Reuse `connect::pick_tab`/`is_internal` (connect.rs:48-89) for the first choice.
- **MCP host** (crates/cli/src/mcp.rs):
  - New tools: `tab_open{url}` (opens in the Druzhe group and becomes current), `tab_switch{tab_id}`,
    `tab_close{tab_id}` (agent tabs only).
  - `tabs` lists owner, allowed and current.
  - A switch calls `forget_page()`.
  - Recording: `tab_open` and `tab_switch` are recorded as a `Navigate` to that tab's URL. A flow
    replays in one tab; real multi-tab flows are out of scope.
  - `INSTRUCTIONS` gain three rules: open your own tab with `tab_open` for new sites and use user
    tabs only when listed as allowed; for open-ended requests (find, check, list) gather and report,
    then ask which to start; use `web_search` or a search-engine tab to find where to go.
- **Host registration:** `bagent setup --host claude|codex|gemini` runs the official add command
  (`claude mcp add --scope user bagent -- bagent mcp`, `codex mcp add …`, `gemini mcp add …`), or
  prints it with `--print`. It only does this when explicitly asked.
- **Popup** (no Figma frame, so it follows the existing tokens and components):
  - A "Tabs Druzhe can use" list, with owner badges and a × to remove a user tab.
  - An "Any tab" switch with one line of warning text.
  - "Attach this tab" stays.
  - Fix: a `lastError` of "forbidden" or "not found" shows *Set up needed* with the reason, never a
    blank *Connecting*.

## Tasks (herdr panes; F first by the lead, then A and B in parallel, then D)
- [x] **F (S), contract.** core `relay.rs`, `protocol.ts` and `fixtures/relay.json`, with tab_id fields and the new messages and round-trip tests.
  - verify: `cargo test -p bagent-core`, `npm --prefix extension test`
- [x] **A (L), Rust.**
  - Per-tab relay view.
  - Multi-tab `Service` (open, switch, close, current; generation; overlay; screencast key).
  - cdp target helpers; MCP tools and instructions; the `any_tab` config for direct mode.
  - `setup --host`.
  - owns: crates/** (except core/src/relay.rs)
  - verify:
    - unit: relay routing by tab over duplex; service switch refuses stale refs; open, switch and close in direct mode against a fake transport; MCP tools wired.
    - live (`#[ignore]`, Chrome): open 2 tabs, act in each, close own.
    - `scripts/verify.sh`.
- [x] **B (M), extension.**
  - The multi-tab router (Map of tabs and owners), the tab group (adds the `tabGroups` permission),
    the access policy plus the `any_tab` storage and the `policy` message.
  - The open, close and activate handlers; events tagged by tab.
  - Popup: the tab list and the Any tab switch, plus the stuck-Connecting fix.
  - owns: extension/** (except protocol.ts and the fixture)
  - verify: `npm --prefix extension test`, covering the policy (allowed and refused), owner tracking, group creation, close of a user tab refused, view states, and the forbidden-host mapping.
- [x] **D (M), lead.**
  - Merge and verify.
  - An e2e block in which the extension opens a second tab, the agent acts in both, a user tab is
    refused until attached, and its own tab closes.
  - Docs: README tabs section, ADR 0011 (tab access model), CHANGELOG.
  - Then a **live host run** with headless `claude -p` and bagent MCP on fixtures: "find the job,
    open the editor in a new tab, write a post about it, publish". It works across 2 tabs, publish
    is gated, and you approve.

## Out of scope
- A task box in the browser (side panel or dashboard); the user chose host apps.
- Multi-tab flows on replay: a recorded flow replays in one tab.
- Watching host-mode runs on the dashboard (MCP and dashboard can't share the socket today).
- Approving from the popup.
- The standalone `bagent run` agent stays single-tab.

## Verify
- `scripts/verify.sh` and `scripts/e2e.sh` pass.
- On the user's Chrome, after `bagent setup --host claude`, in Claude Code: "Go to Wikipedia, find
  today's featured article, then open the local editor in a new tab and draft a short post about
  it; ask me before publishing."
- Expected: the Druzhe tab group appears with 2 tabs, the overlay shows in each, the publish dialog
  asks, and the popup lists both tabs.
- A user tab outside the group is refused until attached or until "Any tab" is on.
