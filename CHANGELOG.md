# Changelog

All notable changes are listed here. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/).

## [Unreleased]

### Added
- `tab open --keep` (MCP `tab_open keep: true`): the tab stays open after the task, for the user
  to check later, and no `tab_open` reuses it. `druzhe tab close` with no id closes the current tab.
- `druzhe extension reload` reloads the Druzhe extension (an unpacked one then runs a rebuilt
  `extension/dist`) and waits for it to link again; no trip to `chrome://extensions`.
- Error responses carry their code in a `code` field (`stale_ref`, `covered`, `may_have_run`,
  ...), with two new codes: `stopped` (the user pressed Stop) and `paused` (Take over).

### Fixed
- An agent that acts or navigates before opening a tab (Codex, Gemini, the CLI) gets its own tab
  in Druzhe's group, behind yours in background mode, instead of taking your active tab. A tab you
  attached from the popup is still the one it works in.
- Stop ends only the task it was pressed for: a page's dock stops the agent that acted there last,
  the side panel the task it shows. Other agents and CLI runs go on (before, one Stop stopped every
  agent, so a run could report a Stop nobody pressed for it). The dashboard's Stop still stops all.
- The CLI never moves to another tab on its own: when the extension lost the tab it worked in, the
  next call says there is no current tab instead of attaching the user's active tab.
- `form` names a field by the question above it when no label points at it (Ashby's question
  titles, instead of an id-like name or "Start typing..."), and shows what a react-select-style
  combobox has chosen.
- Switching to a tab in a minimized window restores the window.
- With approvals off nothing asks: a profile value not bound to the site goes in unasked (audited,
  and asked again once approvals are back on). Settings says that only CAPTCHAs still come to you.
- In background mode a CAPTCHA hand-over never brings its tab to the front: you get a notification.
- An upload whose file input could not be found is refused (nothing was sent), never reported as an
  approved action that may have run.
- Stop takes effect at once. The dock and the side panel no longer sit on "stopping" until the agent
  happened to make its next call: the task ends right away (its recap says "stopped by you"), every
  dock shows "stopped", and a wait in progress (a navigation, a `wait`, looking for an element, the
  page settling) ends within a moment. The agent's next actions are still refused until it gives up.

## [0.1.3] - 2026-12-17

### Added
- Flows save themselves: an MCP task whose last act succeeded is saved as a flow when it ends
  (named `site: last click`), unless a flow already replays the same way. Every value it typed,
  selected or uploaded is a var, profile values are stored as placeholders, and a task whose page
  address holds credentials (a token, a password) is not saved.
- Settings › Tabs › "Work in the background" (`[chrome] background`, on by default): Druzhe's tabs
  open behind yours in its tab group and never come to the front, not when it opens, switches or
  clicks in them, so you keep working while it does. A check only you can pass (a captcha) still
  shows you its tab.
- Settings › Tabs › "Close tabs when done" (`[chrome] close_tabs_when_done`, on by default): the
  tabs an agent's task opened close when the task ends (it disconnects, or makes no call for 10
  minutes: `[daemon] task_idle_secs`); your tabs never do. `tab_open` reuses an idle Druzhe tab of the same site (`new: true` opens another).
  Tabs can be named (`tab_open name=...`, `tab_rename`, `tab_switch` by name); names show in
  `tabs`, the dashboard and, while Druzhe has one named tab, its Chrome tab group label.
- MCP tool `form`: every form field with label, kind, required, value, options, state and ref.

### Fixed
- Agents sharing one Druzhe stay out of each other's way: an agent's `attach` changes only its own
  current tab, it cannot close another agent's tab, its GIF recording shows only its own tab, a
  disconnected agent's queued requests never run, and its approvals no longer wait on another
  agent's session. A task's tabs and its saved flow end on the same clock, and a tab you took
  over never closes with the task.
- `batch` reports a failed step as an error (with the steps that ran before it), not a success.
- A flow replay stops when the user says no to, or does not answer, an approval the live action
  asked for, instead of trying to heal the step. The dashboard shows an approved action that then
  failed in the browser as failed.
- Druzhe no longer gives up the moment a target is missing: it keeps looking for up to 5 seconds
  for an element that hasn't appeared yet or that a re-render briefly removed (finding a ref's
  element again by its role and name), and a click waits up to 2 seconds for a hidden element to
  show. A ref from a page that navigated away, or several matches, still fails at once.
- In the background, Druzhe's tab acts as if it had focus (Chrome's focus emulation), so type-ahead
  suggestion lists and menus that close on blur stay open for the click, and the page keeps
  rendering; before, picking a suggestion did nothing and could hang for 30 s.
  Out-of-process iframes (a cross-site embedded form) get it too, and `scripts/e2e.sh` runs the
  whole Chrome suite a second time with every page in a background tab.

## [0.1.2] - 2026-12-08

### Added
- The Druzhe extension is on the Chrome Web Store:
  https://chromewebstore.google.com/detail/druzhe/oemdeijodppippofjpfebpjdbomgocln
- Every install ends with the way to the extension: `brew install` prints "run `druzhe`, then add
  the extension" with the store link, `druzhe connect` prints the store link, and so does the
  installer when it can't open the dashboard.

### Fixed
- The agent's cursor and dock show whenever `[chrome] overlay` is on, also when Druzhe runs from
  the CLI or the dashboard; before, only an MCP host turned them on.
- A click on an element under a floating bubble or bar is tried again from the middle of the
  window before it is refused; when it is still covered, the error names the cover's own close
  button (`it has a "Dismiss notification" button`).
- `offscreen` no longer marks content scrolled up inside a panel, which scrolling reaches.
- Clicks in a background tab no longer fail as "outside the viewport" or "covered" on panels that
  slide or fade in (HackerNoon's story settings, for one). Chrome pauses animations in hidden
  tabs, so a click first skips them to their end; if the element is still off-screen or covered,
  Druzhe brings its tab to the front once and tries again.
- `tab_open` waits for the new page to load, so a `read` right after it no longer sees an empty
  `about:blank`.
- A click that makes the page ask its server first and then navigate ("Start draft", "Create")
  now waits for that navigation and reports the new URL, instead of returning the old page.
- `upload` works on buttons and drop areas that open the file picker, not only on
  `<input type=file>`. An upload that can't start (no picker, a file outside the allowed
  folders) now says nothing was sent, instead of "the approved action may have run".
- Snapshots mark controls laid out where no scrolling reaches, such as a closed side panel, as
  `offscreen`; show `pressed=` on toggle buttons; and cut field values past 300 characters, so a
  rich editor holding a whole article no longer floods every snapshot.
- After an action, the page diff (MCP) and the CLI start with what happened to the controls:
  `revealed` (came on screen), `new`, `gone` and `hidden`. Clicking an unnamed button now says
  what it opened, and the CLI says `no visible change` when a click did nothing.
- Unnamed controls get `at:` (where in the window, e.g. `top-right`) and `by:` (the text beside
  them) hints, so icon buttons can be told apart without a screenshot.
- Snapshots mark `looks-selected` on choices shown only by styling: the one filled pill among
  white ones, a coloured "Yes" beside a plain "No", or a `selected`/`is-active` class.
- Page dialogs never freeze the tab: an alert is closed, a confirm or prompt is cancelled, and a
  "Leave site?" keeps the page the first time (`navigate` says it may have unsaved changes; a
  second navigate leaves). Before, every command hung until it timed out.
- Actions wait for the page to stop changing (at most 600 ms), so a menu or suggestions that
  open a moment after a key are in the next snapshot; clicks wait for the element to stop
  moving, so a menu sliding into place is clicked where it lands.
- A click that opens a page in a new tab says so, with the tab's id, instead of looking like it
  did nothing.
- `tab_close` works on Druzhe's tabs after a daemon restart (it said "not connected", or "only
  tabs Druzhe opened" for tabs listed as the agent's).
- An action whose target can't be parsed says nothing ran, instead of "may have run".
- `druzhe act wait` takes `text=…` and `url=…`, like the MCP `wait`.
- CLI targets take `text=Some text` (the innermost element showing it, such as a paragraph in an
  editor) and XPath (`xpath=…` or `//…`), besides refs and CSS.

## [0.1.1] - 2026-12-06

### Added
- Druzhe tells you when a new version is out: a line in the extension's popup and side panel and a
  dashboard banner ("Druzhe 0.1.2 is available", What's new, Update), and Settings › Updates with
  "Check now". It asks GitHub at most once a day (one anonymous request; `[updates] check = false`
  turns it off). Update installs it the way you installed Druzhe and restarts the daemon;
  `[updates] auto_install = true` does that by itself while nothing runs.
- `druzhe update` (`--check` to only compare, `--yes` to skip the prompt): Homebrew, install.sh,
  npm (npx fetches the latest) or cargo (prints the command).
- Agents are told once per session that a newer Druzhe is out, and to run `druzhe update` only if
  you agree; no MCP tool or socket command can update.
- One Settings page, on the dashboard; the extension's gear (popup and side panel) opens it,
  starting a dashboard if none runs and reusing an open dashboard tab. In order: approvals (trusted
  sites where Druzhe sends without asking, still logged; "Don't ask me (all sites)" behind a
  confirmation, with an amber OFF badge and an "Approvals off" banner while on; also ask in a system
  dialog), per-agent access (Can act, Read only, Off, plus "Other agents" and standalone runs),
  sites (the allowlist), upload folders, your profile values (hidden until Show), tabs ("Any tab",
  now saved in `[chrome] any_tab` and kept in sync with the side panel's switch, and the tabs Druzhe
  may use, with Detach), token usage, and the models standalone runs use (collapsed). Each section
  saves on its own and sends only what changed. Only you can change them; no agent tool or socket
  command reaches them. The Sites section no longer shows the "Ask before visiting" switch, which
  never did anything (outside a non-empty allowlist is always blocked).
- The extension tells you when only you can unblock a step, with one button to fix it: file
  uploads need "Allow access to file URLs", a page Chrome won't let extensions control (do the
  step yourself, then "Done, continue"), a site outside your allowlist ("Allow this site"), or a
  tab not handed to Druzhe. Druzhe waits up to 2 minutes, then retries once; "Not now" declines.
- An upload from a folder you haven't allowed shows "Allow this folder" (never your home folder or
  the root), so the first upload on a fresh install works after one click. The dashboard's Settings
  has an "Upload folders" card to list, add and remove them.

### Fixed
- An upload from a folder outside `guard.upload_dirs` asked you to approve it and then failed anyway;
  it is now refused before you are asked, and a missing file is reported as not found.
- `upload` reported success when the file never reached the page; it now checks the input
  really holds the files (also for pages that clear the input after reading it).

### Changed
- Approvals appear in the extension (popup, side panel, Chrome notification) and on the dashboard
  only. The system dialog shows only when neither can answer; "Also ask in a system dialog" in
  Settings (`[approvals] native_dialog = true`) brings it back next to them.

## [0.1.0] - 2026-12-04

The first public release: Druzhe's own name, look and installer.

### Added
- Install in a minute: `brew install turman17/tap/druzhe`, the `install.sh` script, or
  `npx -y druzhe`; then `druzhe connect` registers the MCP server with Claude, Codex, Gemini and
  Antigravity (one confirmation each) and installs the Chrome native host. Releases are built by
  cargo-dist (macOS and Linux, arm64 and x86_64) and cut by release-plz; plugin manifests for Claude Code, Codex, Gemini CLI and Antigravity, and an MCP
  Registry entry, are generated from `distribution/druzhe.json`. Nothing is published yet.
- Approval previews: a held request shows what it would send (method, site, readable fields; profile
  values masked, passwords and tokens hidden) on the popup, side panel, dashboard and in the host.
- Recaps: each finished task shows what was done, steps, time, tokens and cost when known, the GIF if
  recorded, and the flow it was saved as, in the side panel and on the dashboard's Recaps page.
- Flow schedules: run a flow hourly or daily at a set time from the dashboard or the side panel; the
  daemon replays it with zero model calls and irreversible steps still wait for approval.
- First run like Fetchira: `druzhe` in a terminal (and the installer at its end) opens the dashboard,
  which connects every agent it finds (Claude Code, Codex, Gemini CLI, Antigravity) with the MCP
  server and the Druzhe skill, installs the extension's native host, and shows "Connected to your
  agents" with a Disconnect per agent. `druzhe connect --yes` does the same headless; piped stdin
  still serves MCP. API: `GET /api/agents`, `POST /api/agents/connect|disconnect`.
- The extension opens a setup page on install that knows whether the Druzhe program is there:
  missing (install commands for your OS), installed but not linked to this extension
  (`druzhe connect --yes`), or linked (version, connected agents, next steps). It updates by
  itself; the popup and side panel link to it while setup is needed.
- Chrome Web Store package and listing: screenshots from a real run, promo tile, updated text.
- The Druzhe skill (`skills/druzhe/`): when to use Druzhe over built-in browser tools and how,
  installed into each agent's skills folder and generated into every plugin bundle.
- README badges for releases, downloads, npm installs and stars.
- Demo video at the top of the README (`docs/druzhe.webp`, 1080p MP4 for presentations): a real Claude
  run on Larchwick, a new offline cabin-booking demo site (`fixtures/sites/cabins/`), cut in a
  Remotion project (`video/`) from footage that `scripts/demo/capture.sh` records.
- The MCP instructions name the profile keys (never their values), so a host can fill "my details"
  without the user spelling out placeholders.
- README rewritten short: hero, bench card, install, screenshots, a guide table and a page for
  agents (`llms-install.md`). The long sections moved to `docs/setup.md`, `docs/tools.md`,
  `docs/standalone.md`, `docs/cli.md` and `docs/safety.md`; added `CONTRIBUTING.md` and `SECURITY.md`.
- Druzhe asks when a click sends data, not before it: the click runs, and the first request that
  would change something (POST, PUT, PATCH, DELETE) is held until you approve; denied, nothing is
  sent. Buttons that only change the page (a "Publish" that opens a preview, "Apply filters")
  no longer ask. Key presses, submits into a new tab and service-worker pages still ask first.
- Bench matrix: `scripts/bench_hosts.py` runs hard fixture tasks (shop, late table, wizard,
  editor, two-tab compare) through Claude, Codex, Gemini (agy) and a Claude in Chrome baseline,
  with tokens, cost, time and checks per run.
- Faster runs: the MCP tool `batch` runs several acts (fill, fill, click) in one host turn and returns
  one diff; `tab_open` and `navigate` take `read: true` to open, settle and return the page text in
  one call; a `wait` over 1 s ends as soon as the page is idle; the cursor glides in 120-320 ms.
- CAPTCHA handover: when a page shows a CAPTCHA or another human check, Druzhe brings the tab to the
  front, notifies you (Chrome notification, amber icon, popup "Needs you", dashboard banner, or a system
  notification without the extension), waits while the cursor breathes, and continues by itself once you
  pass the check. It never tries to solve it. MCP tool `wait_for_user`.
- The cursor floats between steps, glides by distance, presses on click and carries a "Druzhe" tag.
- Learned approvals: Druzhe watches what each button does (sends data to the site, navigates, or only
  changes the page) and remembers it per site. Buttons that only change the page stop asking, and buttons
  that sent data always ask, saying what they sent last time. The popup and dashboard offer "Always allow
  on this site" and "Always ask". Settings lists remembered buttons; `druzhe learned list|forget`.
- Approve from the popup: a gated action turns the Druzhe icon amber with a count, and the popup shows
  the action, site, reason and profile keys. Deny is the default (Enter); approve with Cmd/Ctrl+Enter. Every
  channel is asked at once (popup, dashboard, Claude, macOS dialog) and the first answer wins.
- Watch Claude-driven runs on the dashboard: `druzhe ui` next to a running `druzhe mcp` serves the dashboard
  from that session, and `druzhe mcp` takes over an open dashboard on the same address.
- Multi-tab flows: `tab_open`/`tab_switch`/`tab_close` are saved as `open_tab`/`switch_tab`/`close_tab`
  steps with tab aliases, and `flow_run` replays them in new tabs with no model calls.
- Multi-tab: the agent opens its own tabs in a "Druzhe" tab group and switches between them (MCP
  `tab_open`, `tab_switch`, `tab_close`; CLI `druzhe tab open|switch|close`). Your tabs are used only
  when attached from the popup or with **Any tab** on (`[chrome] any_tab` in direct mode). The popup
  lists the tabs Druzhe can use. `druzhe setup --host claude|codex|gemini` registers the MCP server.

### Fixed
- The on-page cursor stays on when the overlay's first install races a new tab, so it glides to every
  filled field and to a held click.
- A click whose hit-test lands on a `::before` or `::after` element acts on its owner instead of
  failing with a TypeError.
- An approved click on a covered element was reported as "may have run"; it is now "refused" (nothing ran).
- After `druzhe mcp` took over from the dashboard, the first call failed before the extension relinked.
- In direct mode the MCP `attach{tab}` tool could pick a user tab without `[chrome] any_tab`.
- An attach to the tab the extension already held never answered, so the daemon timed out.
- `druzhe tabs` failed when no tab was allowed, because it attached one before listing.
- The popup no longer hangs on a blank "Connecting" when Chrome refuses the native host.

### Changed
- One binary, `druzhe`: the old `bagent` command is gone (smaller install), and the MCP server
  reports itself as `druzhe`. Release builds are stripped and use thin LTO.
- Druzhe's own look: deep teal across the dashboard, extension and page overlay, with amber for
  "needs you". The orange accent is gone.
- The extension relay now uses Chrome native messaging (`com.druzhe.bridge`). Run `druzhe setup` once, load the
  extension, and it connects with no pairing. The dashboard Connection page shows Connected, Not set up
  (with a copy button for `druzhe setup`), Waiting for the extension, or Disconnected.

### Removed
- Pairing: TCP port 47321, Host/Origin checks, pairing codes, the HMAC challenge and the token file;
  `druzhe pair`/`unpair` and `POST /api/connection/pair` and `/unpair`.

### Added
- Two run modes: host mode (`druzhe mcp`, an MCP server for Claude Code, Claude Desktop, Codex and
  Gemini CLI) and standalone (`druzhe run`, with your own API keys).
- MCP tools: tabs, attach, navigate, snapshot, act, read, wait, flow_list, flow_run, flow_heal,
  flow_save, record_start, record_stop, web_search, web_read.
- Standalone agent: a top-tier planner, a single-action executor, a verifier, and per-tier routing
  that escalates to vision.
- Flows in SQLite: record, zero-LLM replay, per-step heal saved as a new version, JSON export and import.
- `druzhe bench`: runs a task file N times (learn, then replay) and writes JSON and markdown cost reports.
- Local dashboard (`druzhe ui`): live run view with screencast and GIF recording, confirmations, flows,
  audit log, usage, settings and connection.
- Connection by Chrome auto-connect (`DevToolsActivePort`) or by the MV3 extension over native messaging.
- Vault: `profile.toml` values as `{{profile.key}}` placeholders, bound to origins.
- Append-only JSONL audit log.
- Accessibility snapshots with durable refs, snapshot diffs, text read and an activity overlay.
- Fetchira-backed `web_search` and `web_read`.
- Fixture sites and `scripts/e2e.sh`, which covers CLI scenarios and optional host mode.

### Security
Hardening from three review waves.

Review wave 1 (X1, X2):
- Replay and heals are judged by the guard. The classifier fails closed: unknown focus, uploads,
  unnamed refs and Enter in a form field all ask.
- An irreversible action is never re-run once it was approved or may have run. Heals keep the flag.
- Flow var values cannot inject `{{profile}}` placeholders.
- Extension pairing uses challenge-response and runs one at a time. Tokens are redacted from logs.
- Uploads are limited to `[guard] upload_dirs`. Resolved vault values stay out of error messages.

Review wave 2 (X3, X4):
- One `Guarded` path for CLI, MCP, dashboard and agent (ADR 0009).
- The classifier judges the element on the page at act time, not the name a caller gave it.
- Typing a newline counts as Enter.
- Vault keys never resolve in a navigation. A key bound to origins asks once per new site.
- The allowlist refuses non-http(s) URLs, `about:blank` aside.
- The agent cannot reach the dashboard or relay ports.
- The extension keeps its token only after the popup's code matches.
- One action mutex, and refs from an older snapshot are refused. `flow_save` will not overwrite a
  flow without its version.
- Confirmations never fall back to a terminal prompt when the daemon is detached.

Review wave 3 (X5, X6):
- `attach` accepts only loopback WebSocket URLs.
- Vault values are masked back to placeholders in all page output.
- The classifier covers form-submit buttons and more verbs.
- Approved acts never re-run. Cancelling a run while a confirmation is open stops it.
- The untrusted-content fence applies everywhere, and `web_read` goes through the guard.
- The audit log is created with mode 0600.
- Config is reloaded live, and usage is logged on every exit.
- The relay surfaces bind errors, and an unconfirmed pairing token is dropped.

### Fixed
