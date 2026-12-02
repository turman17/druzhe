# Plan: learned approvals   branch: feat/learned-approvals

## Context
Today a fixed word list decides what needs approval (`is_irreversible_text` in
crates/guard/src/classify.rs:251-270): "Publish" means ask. In the live run this asked twice: once for
"Publish", which only opens a preview, and once for "Publish now", which actually publishes. Meanwhile a
harmlessly named button that does send data ("Continue" on a checkout) is only caught if it is a form
submit.

The user wants an agent that **finds out what a button does and remembers it**, not hard-coded rules.

Decisions from the user:
- **Learn from observed effects.** No model call is needed, so it works in host mode and page text
  can't fool it.
- **Per-site overrides** in the approval popup: "Always allow on this site" and "Always ask".

Branch `feat/learned-approvals` off `feat/approvals`.

## Design
- **Observe effects during every act.** In crates/page/src/browser.rs `act()`, alongside the existing
  `settle` (act/wait.rs:195), enable `Network` on the tab and collect `Network.requestWillBeSent`
  between dispatch and settle.
  - A request counts as a **mutation** when its method is POST, PUT, PATCH or DELETE (a form submit
    is a POST `Document` request), and it goes to the same site (registrable domain, approximated by
    the last two labels; .co.uk-style suffixes are handled) or is the page's own form action.
  - Resource types Ping, Image, Script, Stylesheet, Font, Media and beacon/analytics requests are
    ignored.
  - Also recorded: top-level navigation (already known: `navigated`) and whether a dialog or
    `aria-modal` appeared (from the snapshot diff).
  - New field: `ActOutcome.effects: Effects { mutations: Vec<"POST /path">, navigated: bool }`,
    default empty.
- **Memory** (crates/guard/src/effects.rs): `effects.json` in the data dir with mode 0600, the
  same pattern as `VaultGrants` (vault.rs:292).
  - Key: origin + element signature (role, normalized accessible name, and form action path if it
    is in a form). Ref ids are never part of the key.
  - Value: `{kind: "ui_only" | "commits", last: "POST /stories", seen: n, user: null | "allow" | "ask"}`.
  - A button that has ever been seen to commit stays `commits` (a sticky upgrade). Only a user
    override can downgrade it.
- **Decision** (crates/guard/src/guarded.rs, before `live_reason`):
  1. A user override `allow` means no ask; `ask` means always ask.
  2. Learned `commits`: ask, and the reason says "last time this sent POST /stories".
  3. Learned `ui_only`: no ask, and the audit records `allowed (learned: only changes the page)`.
  4. Unknown: today's classifier decides whether to ask the first time (still the conservative
     floor). After the act the observed effect is stored. An unknown button the classifier let
     through that turns out to commit becomes `commits`, so it asks from then on.
  - Upload, Enter in a form field and typed newlines keep today's rules (focus-based). Their effects
    are recorded but not used to skip asking for uploads; uploads always ask.
  - Replay: the same memory applies to flow steps.
- **Overrides from the approval channels.**
  - `ConfirmAnswer` gains `remember?: "allow" | "ask"` (relay contract).
  - The dashboard approve and deny API takes the same field.
  - Popup Needs-approval buttons: Deny, Approve, and a small "Always allow on <site>" checkbox.
  - Settings, on the dashboard, gets a **Remembered buttons** list (site, button, what it did, your
    choice) with Forget. New routes: `GET /api/learned` and `DELETE /api/learned/:key`. The CLI gets
    `bagent learned list|forget`.
- **Prompt text:** the confirmation shows what was learned. For example: "Publish now · last time sent
  POST /editor/publish", or "first time: Druzhe will learn what this does".
- **Fixture:** editor "Publish now" sends `fetch('publish', {method: 'POST'})` before navigating, so
  the learner sees a real mutation. Preview "Publish" stays UI-only.

## Tasks (herdr panes; F by the lead, then A and B in parallel, then D)
- [x] **F (S), contract.** `ActOutcome.effects` in core, `ConfirmAnswer.remember` (core relay.rs,
  protocol.ts and the fixture), and `ConfirmRequest.learned: Option<String>` for the prompt text.
- [x] **A (L), Rust.**
  - Files: crates/page (effect capture), crates/guard (effects.rs, the decision, the audit
    reasons), crates/cli (the hub `remember` path, `bagent learned`, ui routes, service commands),
    crates/relay (pass `remember` through).
  - Tests:
    - effect classification (method and type filters, same-site, beacon ignored);
    - memory: sticky commits, overrides, file mode 0600;
    - the decision table;
    - a live `#[ignore]` Chrome test on the editor fixture: the preview "Publish" asks once, then
      not again; "Publish now" asks and shows the POST; an override allow skips it.
- [x] **B (M), extension and webui.**
  - The popup's "Always allow on <site>" checkbox and `remember` in the answer.
  - The prompt shows the learned line.
  - The webui Settings "Remembered buttons" list with Forget, and the dashboard approve or deny with
    remember. Rebuild webui/dist.
  - Tests: view states and the answer payload; webui mock and tests.
- [x] **D (M), lead.**
  - Merge, verify, and the fixture POST.
  - An e2e block on the editor: run 1 asks for both buttons (stub approve); run 2 asks only for
    "Publish now".
  - ADR 0013 (learned approvals; supersedes the keyword rule as the sole decider). README and
    CHANGELOG.
  - The live run with Claude: first publish asks twice, second publish asks once ("Publish now" with
    the learned POST).

## Safety notes
- The learner can only **relax** asking for buttons it has observed to send no data. It never relaxes
  uploads, and a single observed mutation is enough to ask forever unless the user overrides.
- The memory key never includes model-provided names. It uses the live element (`Browser::describe`),
  so a page renaming a button only creates a new, unknown entry, which is still asked about.
- An attacker page could make a harmless-looking button later start sending a POST. The first such
  click goes through unasked, since it was learned as UI-only, and is recorded as `commits`. This is
  the same exposure as today's keyword gaps; it's noted in the ADR.

## Verify
- `scripts/verify.sh` and `scripts/e2e.sh` pass.
- In a live run, publish twice on the editor. The second time it asks only for "Publish now", and the
  prompt says what it sent last time.
- The dashboard Settings shows both buttons. Forget resets them.
