# Druzhe references

## Refs and locators
- `snapshot` lists the page with refs (`e3`). Refs are durable across small page changes; acting on refs
  after another snapshot of the same tab, from any client, is refused: snapshot again.
- `act` takes one action (`click`, `fill`, `type`, `select`, `check`, `uncheck`, `upload`, `press`,
  `scroll`) on a ref, a CSS selector, or a locator such as `{"role":"button","name":"Save"}`. Prefer a ref.
- `batch` runs several steps and returns one diff. `read` returns page text; `tab_open` with `read: true`
  does open and read in one call.
- `wait` accepts ms, `load`, `idle`, text or a URL; prefer text or a URL.

## Reading a snapshot
- `offscreen`: laid out where no scrolling reaches, like a closed side panel. Open what holds it first.
- `looks-selected`: chosen by styling alone (a filled pill, a coloured "Yes"); `pressed=` and `checked=`
  are the page's own state.
- Unnamed controls carry hints: `at:` (where in the window) and `by:` (the text beside them).
- After an action, `changed:` says what was `revealed`, `new`, `gone` or `hidden`: try an unnamed button
  and read what it opened. `no visible change` means the action did nothing visible.
- CLI targets: `@e3`, a CSS selector, `text=Some text` (e.g. a paragraph in an editor) or `//xpath`.

## Tabs
- `tabs` lists tabs with `owner` and `allowed`. Open your own tab with `tab_open` for each new site; use the
  user's tabs only when `allowed=true`. `tab_switch`, `tab_close` and `attach` manage them.

## Profile values
- Type `{{profile.<key>}}` for the user's details. The value is filled in at the browser and masked on the
  page as the same text, so a field that reads back that way is filled.

## Flows
- `flow_list` shows saved flows. `flow_run` replays one with `vars` and no model calls.
- A broken step returns `needs_heal` with `step_index` and `version`; `flow_heal` replaces that step.
- A task whose last act succeeded is saved as a flow by itself when it ends (the agent exits, or makes
  no Druzhe call for 10 minutes), unless a flow already does the same.
- `flow_save` keeps this session's successful acts under a name you choose: `name`, optional `url_patterns`, and `vars` (a value
  typed this session becomes `%name%`). Replacing a flow needs `overwrite` and its `version`.
- `record_start` / `record_stop` record the attached tab to a GIF (max 90 s).

## Approvals and errors
- Held: the action waits for the user (dashboard or MCP prompt). Tell them what is waiting; do not retry.
- Denied: stop and report. Do not try another route to the same effect.
- Refused submit: lists the missing `[required]` fields; get them from the user or the profile.
- Stale ref: snapshot again. Paused: the user took over or `wait_for_user` is open; wait for them.
- Extension not connected: `druzhe connect`, then `druzhe status`.
- "Druzhe X.Y.Z is available": tell the user. `druzhe update` installs it only if they agree; it never
  runs from MCP. `druzhe update --check` only prints the versions.

## CLI
`druzhe tabs | attach | snapshot [-i] [-c] [-s SEL] [-d N] | act click @e3 | read [TARGET]`,
`druzhe flow list | show NAME | run NAME [--var k=v]`, `druzhe run TASK` (standalone agent with your own
API keys). `--json` prints raw output. Most commands start the daemon on demand.
