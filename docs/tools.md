# Tools, approvals and connections

## Approvals and watching

Druzhe learns which buttons matter. The first time it meets a button that might commit something it asks,
and it watches what the click actually did. A button that only opened a preview or a menu is clicked
freely next time. One that sent data to the site keeps asking, and the question says what it sent last
time. You can also tick "Always allow on this site" or "Always ask"; Settings lists what it remembers.

Before anything irreversible (publish, submit, send, pay, delete) Druzhe asks you. The Druzhe icon turns
amber, the popup shows what it wants to do and Chrome shows a notification. You can also answer on the
dashboard or in Claude. The first answer counts and the others close. A system dialog appears only when
neither the extension nor the dashboard can answer; to always get it as well, tick "Also ask in a
system dialog" in the dashboard's Settings (or set `[approvals] native_dialog = true` in config.toml).

When only you can unblock a step, the extension says so with a "Needs you" card and one fix button:
an upload needs "Allow access to file URLs" for Druzhe, Chrome doesn't let extensions control the
page (the Chrome Web Store and `chrome://` pages; do that step yourself), the site is outside your
allowlist, the tab isn't handed to Druzhe, or an upload reads from a folder you haven't allowed
("Allow this folder"; never your whole home folder). Druzhe waits up to 2 minutes and retries once
after your fix; "Not now" tells the agent to skip that step. Only you can add a site to the allowlist
or a folder to the upload folders. To watch a run that Claude drives, run
`druzhe ui` while the session is open: the dashboard comes from that session (live view, steps, approvals).

## Tools

| Tool | What it does |
|---|---|
| `tabs`, `attach` | List tabs; connect and pick a tab |
| `tab_open`, `tab_switch`, `tab_close`, `tab_rename` | Work in Druzhe's own tabs; `tab_open` with `read: true` waits for the page and returns its text. `tab_open` reuses an idle Druzhe tab of the same site (`new: true` opens another) and takes a `name`; `tab_switch` takes a tab id or name. The tabs a task opened close when it ends (Settings › Tabs) |
| `navigate`, `act`, `wait` | Act on snapshot refs (`e3`), CSS selectors or role/name locators; each `act` returns the page diff. `navigate` also takes `read: true` |
| `batch` | Several acts in one call; returns the diff since the start, or at the first failure an error listing the steps that ran |
| `wait_for_user` | Hand a CAPTCHA or other human check to you, then continue when it's solved |
| `snapshot` | Accessibility snapshot with refs; `diff: true` returns only what changed |
| `form` | Every form field (or within `scope`): label, kind, required, value, options, state and ref |
| `read` | Visible text of the page or of one element (`max_chars`) |
| `flow_list`, `flow_run` | Saved flows; replay with zero LLM calls. A broken step comes back as `needs_heal` with a fresh snapshot |
| `flow_heal` | Replace a broken step (checked against the flow version), saved as a new version |
| `flow_save` | Save the acts recorded in this session as a flow. Typed values named in `vars` become `%name%` placeholders. An existing name needs `overwrite: true` and its `version`. Without it, a task whose last act succeeded is saved by itself once the agent exits or makes no call for 10 minutes (`[daemon] task_idle_secs`) (named `site: last click`, typed values as vars), unless a flow already does the same |
| `record_start`, `record_stop` | Record the session as a GIF; `record_stop` returns its path |
| `web_search`, `web_read` | Web search, and reading a URL as markdown without the browser, through fetchira |

Page content (snapshots, text, tab titles, web results) is wrapped in random untrusted-content markers,
so the host model treats it as data.

### Errors from your Settings

The dashboard's Settings (the extension's gear opens it) sets what each agent may do. An agent
set to **Read only** that calls `act`, `batch`, `flow_run`, `flow_heal` or `flow_save` gets
`<tool> refused: <agent> is read only in Druzhe's Settings (Agents). You can look, read and
navigate, but not act on a page; ask the user to allow it.` An agent set to **Off** gets
`Druzhe is off for <agent>: the user turned it off in Druzhe's Settings (Agents). Every tool is
refused; ask the user to turn it back on.` for every tool. Hosts are matched by their exact
`clientInfo.name`; others follow the "Other agents" row. On a trusted site (when the data goes to a
trusted site too), or with approvals off, a step that would have asked runs and comes back as
confirmed (so a failure after it is reported as "may have run", never to retry).

## Confirmations and the one-connection rule

`druzhe mcp` holds the Chrome connection in its own process. While it runs, it also serves the daemon
socket, so `druzhe snapshot` and other CLI commands share that connection. A plain `druzhe daemon`
that is already running is stopped and replaced. A running dashboard (`druzhe ui`) or a second MCP
session is refused, because only one process may drive Chrome.

Actions from every client (MCP, CLI, dashboard, `druzhe run`) take turns on the tab. A ref is only
valid until the next snapshot by anyone, or a navigation: acting on an older one fails with "stale
ref", so take a new snapshot.

When an action needs your confirmation, it goes to the first channel that can answer: the dashboard
queue or **MCP elicitation** if the host supports it, then the native OS dialog, then the terminal.
The native dialog and the terminal are skipped while the extension or the dashboard is there to ask,
unless `[approvals] native_dialog = true`.
Only Claude Code is verified to support elicitation. A host that doesn't, or one that uses protocol
`2026-07-28` (which drops server-initiated requests), falls through to the next channel. If nobody
answers within `confirm_timeout_secs` (default 300), the action is denied.
