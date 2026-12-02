# Plan: approvals, dashboard with MCP, multi-tab replay   branch: feat/approvals

## Context
The user asked to build the three "not built yet" items from the multi-tab work:
1. **Approve from the popup.** Today the macOS dialog is the only in-browser-free way to approve.
2. **Watch a Claude-driven (MCP) run on the dashboard.** Today `bagent mcp` and `bagent ui` refuse
   to run together, because only one process may hold the Chrome connection (`mcp.rs:959-991`).
3. **Replay saved multi-tab tasks.** Today `tab_open`/`tab_switch` are recorded as `Navigate`, so a
   flow replays in one tab (`mcp.rs:415-428`).

Plus the gap found in review: in direct mode the MCP `attach{tab}` tool bypasses `[chrome] any_tab`
(`service.rs:644-650`).

Branch `feat/approvals` off `feat/tabs`.

## Design
### 1. One approval hub, many places to answer (first answer wins)
- New `ConfirmHub` in crates/cli/src/confirm.rs. Every `ConfirmRequest` gets an id and is offered
  at the same time to every channel that is up:
  - MCP elicitation (host mode);
  - the dashboard queue (when a dashboard is served);
  - the **extension popup** (when the extension is linked);
  - the native dialog;
  - the TTY.

  The first answer wins. Every other channel is withdrawn:
  - the native dialog: `kill_on_drop(true)` in `guard/src/confirm.rs:133-158`;
  - the dashboard: the existing `confirmation_resolved` event;
  - the popup: a `confirm_cancel` message;
  - elicitation: its future is dropped.

  A timeout is still a Deny.
- This replaces the single-consumer `take_confirm_queue` (`service.rs:219,320`). The dashboard and
  MCP both subscribe to the hub, which is what lets them coexist (see 2).
- New relay messages:
  - daemon → extension: `ConfirmAsk{id, summary, origin, reason, keys[], expires_at}` and `ConfirmCancel{id}`;
  - extension → daemon: `ConfirmAnswer{id, approve}`.

  The model can't send these: it only reaches tools, and the extension link is Chrome-verified.
- Extension:
  - an attention icon (the exported amber `attention-*` icons) plus a badge count;
  - `chrome.action.openPopup()` when Chrome allows it, else a `chrome.notifications` toast that opens it;
  - the popup's **Needs approval** state from Figma 22:239: the action, origin, reason and
    `{{profile.x}}` chips, with Deny focused by default; Enter denies and ⌘/Ctrl+Enter approves;
  - several pending approvals are shown one at a time with "1 of N".

### 2. Dashboard for whichever process holds Chrome
- The dashboard becomes a feature of the socket owner (daemon, ui or mcp). `ui::run` is split into
  `serve_dashboard(svc, port, token)`, which builds the router (`Ui` only needs `Arc<Service>`, a
  store, a token and a port; see `ui.rs:125`).
- `bagent ui` while an MCP session owns the socket: it sends a new `Command::UiStart{port}`. The MCP
  process starts the dashboard on its own `Service`, so the live screencast, the steps (from the
  audit log) and the approvals all work, and it returns the URL. The CLI opens it.
- `bagent mcp` while a dashboard (`bagent ui`) owns the socket: it takes over instead of refusing.
  It sends `Shutdown` to the dashboard process and binds the socket, then serves the dashboard on
  the **same port with the same token** (read from the runtime dir, mode 0600). The user's open
  dashboard tab keeps working after a short reconnect.
- The webui needs no change beyond the reconnect, which it already does on SSE errors. Check it.

### 3. Multi-tab flows
- New `Action` variants: `OpenTab{url, tab}`, `SwitchTab{tab}` and `CloseTab{tab}`. `tab` is a flow
  alias (`t1`, `t2`, …), not a Chrome id. Steps are stored as JSON, so no SQL migration is needed.
  Bump the flow format version so older binaries refuse these flows cleanly.
- A service-backed `TabsBrowser` (one per run or MCP session) implements `Browser` by delegating to
  the service's **current** tab on each call. `act()` handles the tab actions: open, switch and close
  through `Service::open_tab`, `switch_tab` and `close_tab` (`service.rs:767,796,849`), with an
  alias→id map for the run.
- `Guarded` wraps it as today. The allowlist applies to the `OpenTab` url (as for `Navigate`,
  `guarded.rs:321`), and tab actions are never classed irreversible (`classify.rs:154`).
- The `Replayer` (`flow/src/replay.rs`) runs tab actions as ordinary steps. A postcondition is
  checked on the current tab.
- MCP recording: `enter_tab` records `OpenTab` or `SwitchTab` with an alias, `do_tab_close` records
  `CloseTab`, and `flow_save` accepts an `OpenTab` first step.

### 4. Direct-mode attach
- MCP `attach{tab}` in direct mode needs `any_tab` (or the tab being the agent's own). The CLI
  `bagent attach --tab` (the user's own command) still hands a tab over.

## Tasks (herdr panes; F by the lead first, then A, B and C in parallel; D by the lead)
Disk: about 20 GB free and each Rust worktree takes about 11 GB, so first `cargo clean` the main
checkout (rebuilt after the merges).
- [x] **F (S), contract.** Confirm messages in core `relay.rs`, `protocol.ts` and the fixture; tab
  variants in core `Action` (`action.rs`), with a `_`/explicit arm in each exhaustive match so the
  workspace builds.
- [ ] **A (L), hub and dashboard.**
  - Files: `crates/guard/src/confirm.rs`, `crates/cli/src/{confirm,ui,daemon,api,commands,main}.rs`,
    `crates/relay/**`, and in `crates/cli/src/mcp.rs` only `claim_socket`, `run`, `answer_confirms`
    and `decide`. Also the direct-mode attach fix in `service.rs::connect`.
  - Tests:
    - the hub: first answer wins, the others are withdrawn, timeout denies, and the native dialog is
      killed (a fake command);
    - relay confirm ask, answer and cancel over duplex;
    - `UiStart` from a client;
    - mcp taking over from ui and keeping the token;
    - direct attach refused without any_tab.
- [ ] **B (L), multi-tab flows.**
  - Files: `crates/flow/**`, `crates/guard/src/{classify,allowlist,guarded}.rs`,
    `crates/cli/src/{service,run}.rs` (except connect), and in `crates/cli/src/mcp.rs` only
    `enter_tab`, `do_tab_close`, `flow_save` and recording.
  - Tests:
    - replay of open, act, switch, act, close against a fake multi-tab browser;
    - the allowlist on `OpenTab`;
    - recording aliases in MCP;
    - a live `#[ignore]` direct-mode replay of a two-tab flow.
- [ ] **C (M), extension.** `extension/**` except protocol.ts and the fixture.
  - The Needs-approval popup state, attention icon and badge, openPopup or notification, keyboard
    handling, answer and cancel handling.
  - Tests: view states, keyboard default, the answer sent once, a cancel clearing it, and the badge count.
- [ ] **D (M), lead.**
  - Merge and verify.
  - e2e: a popup approval answers a gated click (driven through the popup page over CDP); `bagent ui`
    while `bagent mcp` runs serves the dashboard; a two-tab flow replays with 0 LLM calls.
  - Docs: ADR 0012 (approval hub, the socket owner serves the dashboard), README, CHANGELOG.
  - A live host run in a visible test Chrome: Claude does the two-tab job → editor → publish task,
    the user watches it on the dashboard and approves from the **popup**, then `flow_run` replays it
    in two tabs.

## Out of scope
- A task box in the browser.
- The standalone `bagent run` agent using tab actions.
- Publishing to the Chrome Web Store.

## Verify
- `scripts/verify.sh` and `scripts/e2e.sh` pass.
- On the user's Chrome: start Claude Code with bagent, run `bagent ui`, and the dashboard shows the
  live run. A Publish shows the amber icon, and the popup approves it while the macOS dialog
  disappears. "Replay the saved flow" opens two tabs again with no model calls.
