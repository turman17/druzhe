# 0011: Tab access for a multi-tab agent

Date: 2026-12-02 · Status: accepted

## Context
Tasks now span sites ("find my Jira tasks, then draft a reply in Gmail"), so the agent has to open and
switch tabs. The user's tabs hold mail, banking and chats, so the model must not be able to read or act
in them just because it asked to.

## Decision
- The agent opens its own tabs (`OpenTab`) and keeps them in a "Druzhe" tab group. It may use these
  freely and is the only one that may close them.
- A user tab is usable only when the user attaches it from the popup, or turns on **Any tab**
  (`chrome.storage`, off by default). The extension enforces this: it owns the debugger, and the model
  only reaches it through the daemon. Refusals name the two ways to allow a tab.
- In direct CDP mode there is no extension, so `[chrome] any_tab` (default false) plays that role. The
  tab `bagent attach` picks counts as handed over by the user.
- The daemon keeps one current tab. Every open, switch or close bumps the ref generation, so a ref from
  another tab is refused.
- Recorded flows stay single-tab: `tab_open` and `tab_switch` are stored as a `Navigate`.

## Consequences
- Each attached tab shows Chrome's "is debugging this browser" bar.
- Host-mode prompts get three rules: work in your own tabs, report and ask on open-ended requests, and
  use search to find where to go.
- Multi-tab replay, popup approvals and a task box in the browser are later work.
