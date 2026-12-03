# Druzhe v2: easy to install, easy to trust, its own look
Goal: a new user installs Druzhe in a minute, sees what it does in a Druzhe-only look, approves
exactly what will be sent, and gets a recap and a reusable flow from every task.
Users / context: people using Claude, Codex or Gemini who want a browser agent in their own Chrome.
Decisions (user, 2026-12-03): all six items; agent look = companion dock; brand = deep teal with
amber for "needs you"; command renamed `druzhe` with `bagent` kept as an alias.

## Acceptance criteria
- [ ] Install: `brew install <tap>/druzhe` (formula + release workflow in repo), then
      `druzhe connect` registers the MCP server with Claude, Codex and Gemini/agy after one
      confirmation each, and installs the native host. Extension packaged for the Chrome Web
      Store (zip + listing + privacy policy); a Claude Code plugin manifest exists. `bagent`
      still works as an alias.
- [ ] Approval preview: when a held request is asked about, the popup, side panel, dashboard
      and MCP prompt show what will be sent: method, site, and the readable fields (JSON or form
      body, values shortened, profile values masked, passwords/tokens hidden).
- [ ] Side panel: Chrome side panel shows the live run (steps, current caption), approve/deny
      inline with the preview, Stop, and Take over / Hand back (Druzhe pauses while you drive).
- [ ] Recap: each finished host task gets a recap (what was done, steps, time, tokens/cost when
      known, GIF if recorded, "saved as flow") in the side panel and dashboard.
- [ ] Flows library: run, schedule (daily/hourly), export/import a flow file, from dashboard and
      side panel; schedules run in the daemon with zero model calls.
- [ ] Agent look: no page border glow and no bottom bar. A teal companion dock (corner, status,
      step, Stop), cursor with a short comet trail, a soft spotlight ring on the target. Teal
      across overlay, extension icons/popup/side panel and dashboard. Reduced motion respected.
- [ ] README: bench results (matrix), safety result, demo GIF, one-minute install.

## How to verify
- `scripts/verify.sh`, `scripts/e2e.sh`; overlay live test asserts dock/trail/ring and no border.
- Held-request preview unit + live test on fixtures/sites/editor (preview lists title and tags).
- Side panel: extension tests with a fake chrome; manual check in the playground Chrome.
- `brew install --build-from-source ./packaging/homebrew/druzhe.rb` on this Mac; `druzhe connect --print`.

## Out of scope
- Actually publishing to the Chrome Web Store / creating the tap repo (needs the user's accounts;
  we prepare everything and hand over the steps).
- Windows.

## Open questions
- none
