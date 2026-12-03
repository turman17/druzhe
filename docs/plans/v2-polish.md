# Plan: Druzhe v2 polish   spec: docs/specs/v2-polish.md   branch: feat/v2-polish

## Approach
Contract first (lead): teal tokens shared by overlay, extension and webui; `ConfirmRequest.sending`
(the held request, readable) and run-recap/side-panel relay messages. Then three parallel groups
with disjoint files: A = Rust (the only Rust builder), B = extension, C = webui + packaging +
docs. Overlay JS lives in crates/page, so A owns the new look in the page. The rename keeps the
crate name and adds a second binary name so nothing else moves.

## Tasks
- [x] F (S) lead. Tokens: `design/tokens.json` (teal #0F766E family, amber #D97706 for "needs
  you", neutrals) + generated CSS for extension and webui. Contract: core `Sending{method, url,
  fields: Vec<Field{name, value}>, truncated}` on `ConfirmRequest`; relay `RunStep`, `RunRecap`,
  `Takeover{tab_id, on}`, `Stop`; mirrored in extension/src/protocol.ts + fixture.
  owns: design/, crates/core/src/{browser,relay}.rs, extension/src/protocol.ts,
  extension/test/fixtures/relay.json   verify: verify.sh
- [ ] A1 (M) Sending preview: Fetch.requestPaused postData → parse JSON / urlencoded / multipart
  names → fields, mask vault values, hide password/token-like keys, cap sizes; guard fills
  `ConfirmRequest.sending`; MCP prompt + native dialog text show it.   needs: F
  owns: crates/page/src/act/hold.rs, crates/guard/src/{guarded,confirm}.rs, crates/cli/src/{mcp,confirm}.rs
  verify: unit + live editor test lists title and tags in the preview
- [ ] A2 (M) Companion dock look in overlay.js (dock with status/step/Stop, comet trail, ring,
  teal, no border/chip); Stop in the dock reaches the daemon (binding in the isolated world →
  cancel). owns: crates/page/src/overlay/, crates/page/tests/overlay_chrome.rs   needs: F
- [ ] A3 (M) Run steps, recap, takeover, schedules in the daemon: relay RunStep/RunRecap to the
  extension and dashboard SSE; Takeover pauses acting (acts return "paused: user is driving");
  flow schedules (`flows.toml` schedule = "daily 09:00" | "hourly") run in the daemon.
  owns: crates/cli/src/{service,ui,daemon,api}.rs, crates/flow/   needs: F
- [ ] A4 (S) Rename: `druzhe` binary (bagent alias via second [[bin]]), `druzhe connect`
  (native host + MCP registration per host with a y/N each, `--print`, agy support).
  owns: crates/cli/Cargo.toml, crates/cli/src/{main,setup,commands}.rs
- [ ] A5 (M) Hold key presses like clicks (bench 2026-12-03: Enter in the editor's topic box
  asked first and was denied, so no host could add topics). Press Enter/Space and Type with a
  newline run with requests held when the focused element's form doesn't open a new tab; ask
  only when they send data. Update ADR 0014, guard tests, the live hold test (Enter in
  #tag-input adds a chip unasked; Enter that submits a POST form is held).
  owns: crates/guard/src/guarded.rs, crates/page/src/{browser.rs,act/hold.rs}, tests, ADR 0014
- [ ] B1 (M) Side panel (sidePanel API): live steps, approve/deny with the Sending preview, Stop,
  Take over / Hand back, recap card, flows list (run/schedule). Popup slimmed to status + "Open
  panel". Teal icons (regenerate PNGs). owns: extension/src/{sidepanel,popup,view,approvals,
  background}.ts, extension/static/, extension/test/   needs: F
- [ ] B2 (S) Web Store package: `extension/scripts/pack.sh` zip, listing text, screenshots list,
  docs/privacy.md. owns: extension/scripts/, docs/privacy.md, docs/store-listing.md
- [ ] C1 (M) Dashboard teal restyle, recap page, flows library with schedule/export/import,
  approval preview on Confirmations. owns: webui/src/, webui/dist (rebuilt)   needs: F
- [ ] C2 (M) Packaging + docs: packaging/homebrew/druzhe.rb, .github/workflows/release.yml
  (macOS arm64/x86_64 + Linux tarballs), .claude-plugin/ manifest, README rewrite (install in a
  minute, bench table + safety result, demo GIF from a fixture run), CHANGELOG.
  owns: packaging/, .github/workflows/release.yml, .claude-plugin/, README.md, CHANGELOG.md,
  docs/bench/   needs: A4 for names
- [ ] D (S) lead: merge groups one at a time with verify, e2e, rerun the matrix, live check in
  the playground Chrome.

## Groups and order
F first. Then A (A1 → A2 → A3 → A4, one worker, the only Rust builder), B (B1 → B2) and C
(C1 → C2) in parallel worktrees. Max 3 workers.

## Risks
- postData can be large or binary: cap at 64 KB, show names only for files.
- Stop/takeover from the page must not be triggerable by the page's own scripts: the binding
  lives in the isolated world and the dock is in a closed shadow root.
- Schedules running while the user is away hit approvals: a scheduled flow with an irreversible
  step waits for approval and notifies; it never auto-approves.
