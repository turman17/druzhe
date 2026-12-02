# 0006: Safety model

Date: 2026-12-01 · Status: accepted (superseded in part by 0010: the extension relay trust model)

## Context
Prompt injection is unsolved, with a 28-93% attack success rate across products. The agent acts in the user's logged-in browser.

## Decision
- Page text always reaches models wrapped as untrusted data.
- A per-task origin allowlist applies.
- Submit, publish, pay, send, delete actions and captchas pause for **out-of-band** confirmation: MCP elicitation, otherwise a
  native dialog or the terminal. A model can never confirm.
- Secrets are vault placeholders, resolved only when an action runs.
- Everything goes into an append-only JSONL audit log.
- We never evade bot detection: on captcha or block, we hand over to the user.

## Consequences
Some prompts are unavoidable, and reviewing before submit is the selling point. Hosts without elicitation get a dialog.
