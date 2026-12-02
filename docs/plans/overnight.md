# Overnight plan (2026-12-01 → 02)

Requested by the user: finish the tasks, run the audit again, then create a new UI design in Figma (team
"Smart Workout App") with a Ukrainian, Nadsat-style name, plus a design for the extension.
If usage limits stop the session, resume from the first unchecked step here
(`/loop resume docs/plans/overnight.md` keeps it going on its own).

## 1. Finish build tasks
- [x] X4 merged into feat/v1, verify green, worktree removed.
- [x] H2-prep (what can run without the user): `cargo install --path crates/cli`; register
      `bagent mcp` in Claude Code; host-mode end-to-end on the fixture sites through a headless
      `claude -p` session using our MCP tools (record -> replay with 0 LLM calls -> gated submit);
      standalone `bagent bench` on fixtures with the script provider; write results to docs/bench/.
- [x] H2-real stays for the user (checklist written) (needs their accounts, Chrome Allow click and approvals): Medium or
      Substack publish, Greenhouse or Lever apply, Claude in Chrome comparison. Checklist in
      docs/h2-checklist.md.

## 2. Audit again (review wave 3)
- [x] code-reviewer over the whole of feat/v1 (not only the last diff): security, correctness, fake
      tests, spec coverage of docs/specs/v1.md acceptance criteria.
- [ ] Route findings to fix tasks; fix highs before anything else; verify green.
- [ ] /simplify pass and docs (README, CHANGELOG, ADRs if a decision changed).

## 3. Name (Nadsat-style Ukrainian)
In A Clockwork Orange, Nadsat takes Slavic words and spells them in Latin letters: "droog" from друг
(friend), "viddy" from видіти (to see). The product name follows the same rule, in Ukrainian.
- Checked with fetchira, crates.io, npm, GitHub and DNS on 2026-12-01. Druh is taken (druh.dev /
  druh.ai, an AI meeting teammate). Kermo, Bachu, Kermach and Shturman are taken. Pobratym is
  associated with veterans' mental-health projects.
- Chosen: **Druzhe** (друже, "friend!", how Ukrainians call out to a friend). No software or AI product
  uses it. crates.io, npm, druzhe.ai, .dev and .app are all free. druzhe.com is a small community site.
- The design swaps Druh -> Druzhe after the current pass. Code rename and domain registration wait for the user.

## 4. Figma design (team "Smart Workout App", new file "Druh — UI v2", to be renamed Druzhe)
Process: figma-use + figma-generate-design skills, design tokens first (variables, light + dark),
then components, then screens. It follows frontend best practice: 8 pt grid, WCAG AA contrast,
visible focus states, reduced-motion variants, and consistent states (empty, loading, error).
- [x] Brand page: name, logotype, mark (droog eye / cursor), palette, type scale, motion principles.
- [x] Foundations: color/spacing/radius/type variables (light + dark), elevation, icon set rules.
- [x] Components: buttons, inputs, tabs, table rows, step row (tier/model/tokens/$), confirmation
      card, status pill, code/snapshot block, toast, modal, live-view frame with agent cursor.
- [x] Dashboard screens (desktop 1440 + narrow 390): Live run (screencast + steps + caption),
      Confirmations, Flows list + detail, Audit, Usage, Settings, Connection/pairing. Empty and
      error states.
- [x] Extension: popup (paired / unpaired with code-match / attached tab / error), toolbar icon set
      (16/32/48/128, idle/active/needs-approval), in-page overlay spec (border glow, cursor,
      highlight, caption) with motion timings.
- [x] Hand-off notes in the file: tokens map to webui CSS variables, and component names map to
      webui components.

## 5. Morning report
- [ ] Short summary for the user: what merged, audit results, Figma link, decisions needing approval
      (name/rename, H2 targets, push/PR).

## Resume state (written when the usage limit hit)
- Design is done (docs/plans/v1.status/design.md). Next: tell the `design` agent to rename Druh -> Druzhe (друже) in the Figma file.
- X5 merged into feat/v1. verify passed on a rerun; the first run failed, likely the known flaky daemon test.
- X6 is committed on feat/v1-f but not merged (expect a service.rs conflict with X5). Left in X6: L16 (needs service.rs) and L19 (e2e CLI block + irreversible-error test). Then merge, verify, the /simplify + docs pass, and the morning report.
