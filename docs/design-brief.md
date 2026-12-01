# Design brief: Druzhe UI v2 (Figma)

NAME CHANGE: the product is **Druzhe** (друже, "friend!"), not Druh. Druh is taken. Use Druzhe / друже everywhere.

File: https://www.figma.com/design/d0Tpf9sEQEOjxSCYPgdRYO (key d0Tpf9sEQEOjxSCYPgdRYO, team "Smart
Workout App"). Use this file and do not create another. An earlier attempt was stopped, so look at the
pages that already exist and continue from there.

Before any use_figma call:
- Load the skills `figma:figma-use`, `figma:figma-generate-design` and `figma:figma-generate-library`.
- Call create_session with the file key.

How to work:
- Work one section at a time.
- After each major section, call get_screenshot to check it.
- On rate limits, wait and retry.
- If a permission error appears (the user's seat on this team is "View"), call whoami, report exactly
  what failed, and stop.

## Context (read-only)
- docs/specs/v1.md: the product and its features.
- docs/plans/overnight.md, sections 3-4: the name and the design scope.
- webui/API.md and webui/mock/*.json: real data for the screens. Use it instead of lorem ipsum.
- webui/src/pages/*.jsx: the current 7 pages. v2 must be clearly better, not a copy.
- extension/static/popup.html and extension/src/popup.ts: the current popup states.
- crates/page/src/overlay/overlay.js: the current in-page overlay (border glow, cursor glide 320ms,
  ripple, highlight, caption).

## Name
"Druh" is Ukrainian друг ("friend"), the Ukrainian form of Nadsat's "droog" in A Clockwork Orange.
Nadsat writes Slavic words in Latin letters.
- The identity is confident and slightly literary, playful but serious.
- Sparing Ukrainian micro-copy accents are welcome, for example "Добре" for success or "бачу" on the
  live view. Every UI label stays clear in English.
- Use the language idea only. No Clockwork Orange imagery, characters or logos.

## Pages
Cover, Brand, Foundations, Components, Dashboard — Desktop, Dashboard — Mobile, Extension, Overlay,
Handoff.

- **Foundations:** Figma variables with Light and Dark modes.
  - Semantic colors: bg, surface, border, text, muted, accent, success, warning, danger, focus.
  - Spacing on a 4/8 pt scale, radius, and elevation.
  - Type scale: a distinctive display face, a highly legible UI face, and a mono face for tokens and $.
  - Text contrast meets WCAG AA, and the focus ring is visible.
- **Components:** each with variants and states (default, hover, focus, disabled, loading).
  - Buttons, input, select, tabs.
  - Status pill: idle, running, needs-approval, failed, done.
  - Step row: tier badge (replay, cheap, top, vision), model, tokens, $.
  - Confirmation card: action summary, origin, reason, and `{{profile.x}}` chips. Approve and Deny,
    with Deny as the safe default.
  - Flow card and step list with locator and postcondition.
  - Table row, snapshot/code block, toast, modal, empty state, and a live-view frame with the agent
    cursor.
- **Dashboard (1440 and 390 wide):**
  - Live run: screencast, step timeline, caption, cost meter, Stop.
  - Confirmations.
  - Flows: list and detail.
  - Audit.
  - Usage: replay vs LLM share, and $ per task.
  - Settings: providers as `env:` refs only, tier mapping including auto, allowlist, upload dirs.
  - Connection: auto-connect vs extension, and the pairing code match.
  - Empty, loading and error states for Live run and Flows.
- **Extension:**
  - Toolbar icons at 16, 32, 48 and 128, in idle, active and needs-approval.
  - Popup, 360 wide, in these states: unpaired (6-digit code + "Code matches"), paired idle, attached
    tab, needs approval, daemon offline.
- **Overlay:**
  - Border glow, cursor, click ripple, target highlight, caption chip.
  - Motion timings and easing annotated, plus a reduced-motion variant.
- **Brand:**
  - Logotype "Druh", with a Cyrillic "друг" secondary lockup.
  - Mark, palette, and a voice guide with 5-8 examples.
- **Handoff:** token to CSS variable mapping (webui naming), and component to webui component mapping.

## Quality
- Real data from the mocks.
- Consistent auto layout.
- Components are used as instances in the screens.
- Tidy layer names and no detached styles.
