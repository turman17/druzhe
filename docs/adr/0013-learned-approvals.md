# 0013: Learned approvals from observed effects

Date: 2026-12-02 · Status: accepted

Refines [0009](0009-unified-guarded-fail-closed.md): the keyword classifier is no longer the only decider.

## Context
A word list decided what needs approval ("Publish" asks). It asked twice for one publish (a
"Publish" that opens a preview, then "Publish now"), and it missed harmlessly named buttons that
send data. The user wanted the agent to find out what a button does and remember it.

## Decision
- Every act records what the browser saw it do (`ActOutcome.effects`): data-changing requests to the
  same site (POST/PUT/PATCH/DELETE, or any document POST), and top-level navigation. Pings, images,
  scripts, styles, fonts, media, CSP reports and preflights are ignored. If events were dropped, the
  act counts as a mutation, so it fails safe.
- `effects.json` (data dir, 0600) keeps per site and element (`origin role "name"[ in form]`, from the live
  element, never from model-given names): `ui_only` or `commits` (sticky), the last mutation, and the
  user's choice.
- Decision order: the user's "always allow" or "always ask", then learned `commits` (ask, saying what
  it sent last time), then learned `ui_only` (allowed, audited as learned), then the classifier for unknown
  elements. Form submit buttons and uploads are never relaxed.
- The approval popup and dashboard can answer with `remember: allow | ask`. Settings lists remembered
  buttons; `bagent learned list|forget` does the same from the CLI.

## Consequences
- The first click on a button that later starts sending data (a page changing behaviour) goes through
  once, if it was learned as `ui_only`; it is then `commits`. That is the same exposure as the keyword gaps it replaces.
- Learning is no help for buttons that are seen once. The classifier still covers those.
