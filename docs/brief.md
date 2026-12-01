# Brief: browser-agent

Starting prompt for the first agent session in this repo. `docs/research.md` holds the research.

## Goal
An open-source, model-agnostic AI browser agent with a Rust core. It does real web tasks in the
user's own logged-in Chrome (later other browsers), and it's cheaper and faster than Claude in Chrome.

## Core ideas (from research)
1. Rust daemon. Planner, router, executor and verifier. Accepts tasks from a CLI and an MCP server,
   with a chat front end later.
2. Chrome attach in two ways: CDP via the Chrome 144+ remote-debugging toggle, and a thin MV3
   extension (`chrome.debugger`) relaying CDP to the daemon over an authenticated WebSocket.
3. Compact page view: an interactive-only a11y snapshot with `@eN` refs, scoped text reads, and
   diffs between steps. Screenshots only as a fallback.
4. Per-step model routing: tier 0 replays with no LLM, tier 1 is a cheap model doing single actions,
   tier 2 is a strong model for planning and recovery, tier 3 is vision. Escalate on failure, and use
   a cheap verifier to check postconditions. Pluggable providers: Anthropic, OpenAI, Gemini,
   OpenRouter, Ollama.
5. Flow store (SQLite). A successful run is saved as steps, each with a semantic locator and a
   postcondition. Replay with zero LLM calls. On a failed postcondition, escalate that one step and
   patch the flow.
6. Safety: page text is untrusted, a per-task origin allowlist, and user confirmation before
   submit/publish/pay/send/delete and on captchas. Local profile vault with placeholders, so secrets
   never reach the model. An audit log of all actions.
7. Use fetchira (the user's own Rust project, `~/Documents/Github/fetchira`) for read/search tasks
   that need no browser.

## First version: target use cases
- Publish an article to Medium (or Substack).
- Fill and submit a job application on a Greenhouse or Lever form, with review before submit.
- Measure tokens and $ per task against Claude in Chrome.

## Out of scope for the first version
LinkedIn and X automation (their terms forbid it), captcha solving, cloud browsers, a GUI app.

## How to run this session
1. Learn first. Read `docs/research.md`. Then go deeper where the plan depends on it:
   - agent-browser source (snapshot/ref format, daemon design, license)
   - Stagehand caching
   - Chrome `chrome.debugger` and auto-connect specifics
   - Rust CDP and LLM crates
   - fetchira's code, for reuse and style
   Use fetchira and Sonnet subagents for the research, and append findings to `docs/research.md`.
2. Run `/kickoff` (agent-kit setup + interview).
3. Run `/plan-feature` for the first version. Produce `docs/specs/` and `docs/plans/` with file
   ownership and parallel groups. Record key decisions as ADRs in `docs/adr/`.
4. Stop and show the plan to the user for approval.
5. After approval, execute with `/pipeline`, using `herdr-team` for parallel builders in Herdr panes.
