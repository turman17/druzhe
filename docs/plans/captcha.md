# Plan: CAPTCHA handover and floating cursor   branch: feat/captcha-handover

## Context
When a page shows a CAPTCHA, Druzhe already detects it (`detect_captcha`, crates/guard/src/captcha.rs:29)
and tells the host model "hand over to the user" (mcp.rs:394). Then nothing tells **you**: the run just
stops, and you only find out when you read the chat.

The user asked for a notification that a CAPTCHA appeared and they need to act. The model never solves
it. Automatic solving was declined because it is anti-bot evasion.

Outcome:
1. You see a system notification, an amber icon and a popup line.
2. You solve the check.
3. Druzhe notices and the run continues by itself.

Branch `feat/captcha-handover` off `feat/speed`.

## Design
- **Contract (F):**
  - `RelayMsg::Attention{id, kind: "captcha", tab_id, site, message}` (daemon → extension).
  - `RelayMsg::AttentionClear{id}` (daemon → extension).
  - Mirrored in protocol.ts and the shared fixture.
- **Daemon (A):**
  - A `Service::handover(kind, reason, timeout)` that brings the CAPTCHA tab to the front
    (`activate_tab`).
  - It raises attention on every channel:
    - the relay `Attention` message;
    - a dashboard SSE event (`attention`);
    - a macOS/Linux system notification as a fallback when no extension is linked
      (`osascript -e 'display notification'` / `notify-send`, a fixed text with no page content).
  - Then it polls a snapshot every 1.5 s until `detect_captcha` is false, or the URL changes away
    from the challenge, or the timeout passes (default 5 min).
  - When the check is passed it sends `AttentionClear` and the dashboard resolved event.
  - Audit lines are `handover` and `handover_done` or `handover_timeout`.
- **MCP tool:** `wait_for_user{reason?, timeout_s?}`, which runs the handover and returns "solved,
  continue" or "timed out".
  - When an act or snapshot result detects a CAPTCHA, its text says: "captcha detected: call
    wait_for_user, the user is being notified".
  - INSTRUCTIONS gain one line: "On a CAPTCHA or any human check, call wait_for_user; never try to
    solve it."
  - The standalone agent's `Handover` status (agent.rs:761) uses the same `handover()` before giving up.
- **Extension (B):**
  - On `Attention`:
    - the amber attention icon and a "!" badge;
    - a `chrome.notifications` toast, "Druzhe needs you: solve the check on <site>", whose click
      focuses that tab;
    - the popup shows a **Needs you** state ("Solve the check on <site>. Druzhe continues by
      itself.", plus a "Go to tab" button).
  - `AttentionClear` restores the icon and closes the notification.
- **Dashboard (B):** a banner on Live run, "Druzhe needs you: solve the check on <site>", with a link
  to the tab's site. It clears on resolve.

## Tasks (herdr; F by the lead; A is the only Rust builder, with `nice -n 15` and 4 jobs; B runs in parallel)
- [x] **F (S), contract.** core relay.rs + protocol.ts + the fixture.
- [ ] **A (M), Rust.**
  - Files: crates/cli (service handover, the mcp `wait_for_user` tool and instructions, the ui SSE
    event, the system notification), crates/relay (passing attention through), crates/agent (using
    the handover).
  - Tests: the handover clears when the fake page stops showing a CAPTCHA, times out, and sends
    attention and clear; a live `#[ignore]` test on fixtures/sites/captcha where the test removes the
    widget, the handover returns "solved", and the system notification goes through a stub command.
- [ ] **B (M), extension and webui.**
  - The Attention handling, notification, popup state and dashboard banner.
  - Tests: view states, notification calls (fake chrome), clear; webui mock and tests.
- [ ] **C (S), lead: floating cursor** (user request).
  - The cursor never sits still. While idle and between steps it floats: a gentle 3–4 px bob with a
    slight tilt on a ~2.4 s loop, applied to the inner arrow and tag only. The wrapper's translate
    stays exact, so the click-position check (`drawn()`) is unaffected.
  - While Druzhe waits for you (handover) it gently "breathes" with a soft halo pulse.
  - Gliding pauses the float.
  - Reduced motion turns all of it off.
  - Files: crates/page/src/overlay/overlay.js, and the overlay test (state reports `floating`).
- [ ] **D (S), lead.** Merge, verify, docs (README Safety: CAPTCHAs are handed to you), CHANGELOG, and a
  live check in a visible test Chrome on the captcha fixture.

## Verify
- `scripts/verify.sh` passes.
- Live: Claude opens fixtures/sites/captcha. You get a notification and the amber icon. You solve
  the check (in the fixture, by clicking its "I'm human" box) and the run continues on its own.
