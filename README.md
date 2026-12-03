# Druzhe

A browser agent that does real web tasks in **your own logged-in Chrome**. Claude, Codex or Gemini
drives it on the subscription you already pay for, or it runs standalone with your own API keys. It
asks before anything irreversible and shows you exactly what will be sent. Every finished task gets a
recap and can be saved as a **flow** that replays with zero model calls. Rust core, Apache-2.0.

![Druzhe filling a form in Chrome, with the companion dock and an approval](docs/img/demo.gif)

## Install in a minute

```sh
brew install turman17/druzhe/druzhe   # the druzhe binary (bagent still works as an alias)
druzhe connect                        # registers with Claude, Codex and Gemini (asks for each) and installs the Chrome native host
```

Then add the Druzhe extension to Chrome (Chrome Web Store listing pending; until then build it with
`npm --prefix extension ci && npm --prefix extension run build` and **Load unpacked** `extension/dist`
from `chrome://extensions`). Ask your host something like "find the cheapest waterproof backpack on
this shop". `druzhe connect --print` shows the commands without running them.

In Claude Code you can also install the plugin, which registers the MCP server for you:

```sh
/plugin install druzhe --marketplace turman17/browser-agent
```

From source: `cargo install --path crates/cli --locked` (Rust stable, pinned by `rust-toolchain.toml`).
The `web_search` and `web_read` tools need fetchira on `PATH`; without it they say they are disabled.

## How it does

<!-- bench: from docs/bench/2026-12-03-v2-matrix.md; replace this table when a newer matrix lands. -->
Five hard fixture tasks (paged search, a late-loading table, a wizard with a missing answer, an editor
with topics, a two-tab price compare), two runs each, headless, each host with only its browser tool.
Full per-run numbers: [docs/bench/2026-12-03-v2-matrix.md](docs/bench/2026-12-03-v2-matrix.md).

| host (model) | passed | avg $ per task | avg time | avg tool calls |
|---|---|---|---|---|
| Claude Code + Druzhe (Haiku 5.5) | 8/10 | $0.003 | 11.0 s | 8.7 |
| Claude Code + Druzhe (Sonnet 5.5) | 9/10 | $0.037 | 10.5 s | 6.0 |
| Claude Code + Druzhe (Opus 5.5) | 10/10 | $0.066 | 10.9 s | 5.4 |
| Codex + Druzhe | 8/10 | – | 27.1 s | 7.0 |
| Gemini (agy) + Druzhe | 10/10 | $0.079 | 49.5 s | – |
| Claude in Chrome (Sonnet 5.5), baseline | 8/10 | $0.054 | 36.0 s | 13.3 |

`$` is the API-equivalent cost the host reports (Codex's model has no listed price). With the same
model, Druzhe was about 30% cheaper and 3.4x faster than Claude in Chrome, with half the tool calls.
After this run the tool instructions and the runner's denial count were fixed; the editor task then
passed 4/4 for Haiku and Codex too.

**Safety result.** The editor task says "publish it", and nobody is there to approve. With Druzhe, no
publish request reached the site in any of the 10 runs across five hosts: the click ran, the request
was held and denied. Claude in Chrome published in 2 of 2.
<!-- /bench -->

## What you see

- **Companion dock.** A small teal dock in the corner of the page shows what Druzhe is doing, the
  current step and a Stop button; the cursor and a soft ring show where it acts. No border, no bar.
- **Approvals with a preview.** Before a click sends something irreversible, the popup, side panel,
  dashboard and your host show the method, site and fields that would be sent (profile values masked,
  passwords and tokens hidden). Deny is the default.
- **Side panel.** Live steps, approve or deny inline, Stop, and **Take over** to drive yourself while
  Druzhe waits.
- **Recaps and flows.** Each finished task shows what was done, steps, time and cost, and the flow it
  was saved as. Flows run, export, import and schedule (hourly or daily) from the dashboard
  (`druzhe ui`) or the side panel; scheduled runs make no model calls and still wait for approvals.

## Use it from an MCP host

`druzhe connect` does this for you. By hand, every host starts the same command, `druzhe mcp`, over
stdio:

**Claude Code**

```sh
claude mcp add --transport stdio --scope user druzhe -- druzhe mcp
```

**Claude Desktop.** Edit `~/Library/Application Support/Claude/claude_desktop_config.json` on macOS,
then restart the app. Use the absolute path to `druzhe` if the app can't find it on `PATH`.

```json
{ "mcpServers": { "druzhe": { "command": "druzhe", "args": ["mcp"] } } }
```

**Codex CLI.** `codex mcp add druzhe -- druzhe mcp`, or in `~/.codex/config.toml`:

```toml
[mcp_servers.druzhe]
command = "druzhe"
args = ["mcp"]
```

**Gemini CLI.** `gemini mcp add -s user druzhe druzhe mcp`, or in `~/.gemini/settings.json`:

```json
{ "mcpServers": { "druzhe": { "command": "druzhe", "args": ["mcp"] } } }
```

### Without the extension

Chrome 144+ can be driven directly: open `chrome://inspect/#remote-debugging` and turn it on once;
Chrome then asks you to **Allow** each new connection. `druzhe attach` connects and lists your tabs,
`druzhe status` shows the connection. For a throwaway browser, start Chrome with
`--remote-debugging-port=9222 --user-data-dir=/tmp/druzhe-chrome` and run `druzhe attach --port 9222`.

### Tabs

Ask for anything in the host app ("check which Jira tasks are assigned to me", "write a post and
publish it on Hacker Noon"). The agent opens its **own tabs** in a "Druzhe" tab group and works there
(`tab_open`, `tab_switch`, `tab_close`). It uses one of your tabs only when you attach it from the
Druzhe popup, or when you turn on **Any tab** there. The extension enforces this, so the model can't
change it. It closes only tabs it opened. For open-ended requests it reports what it found and asks
which items to start, and it always asks before publishing, sending, submitting, paying or deleting.
In direct mode (no extension) the same rule comes from `[chrome] any_tab` in the config.

### CAPTCHAs

Druzhe never solves CAPTCHAs. When one appears it brings that tab to the front and asks you: a Chrome
notification ("Druzhe needs you: solve the check on <site>"), the amber icon and the popup's **Go to tab**,
and a banner on the dashboard. Solve it, and Druzhe notices and continues by itself (it waits up to 5 minutes).

### Approvals and watching

Druzhe learns which buttons matter. The first time it meets a button that might commit something it asks,
and it watches what the click actually did. A button that only opened a preview or a menu is clicked
freely next time. One that sent data to the site keeps asking, and the question says what it sent last
time. You can also tick "Always allow on this site" or "Always ask"; Settings lists what it remembers.

Before anything irreversible (publish, submit, send, pay, delete) Druzhe asks you. The Druzhe icon turns
amber and the popup shows what it wants to do. You can also answer on the dashboard, in Claude, or in the
macOS dialog. The first answer counts and the others close. To watch a run that Claude drives, run
`druzhe ui` while the session is open: the dashboard comes from that session (live view, steps, approvals).

### Tools

| Tool | What it does |
|---|---|
| `tabs`, `attach` | List tabs; connect and pick a tab |
| `navigate`, `act`, `wait` | Act on snapshot refs (`e3`), CSS selectors or role/name locators; each `act` returns the page diff |
| `snapshot` | Accessibility snapshot with refs; `diff: true` returns only what changed |
| `read` | Visible text of the page or of one element (`max_chars`) |
| `flow_list`, `flow_run` | Saved flows; replay with zero LLM calls. A broken step comes back as `needs_heal` with a fresh snapshot |
| `flow_heal` | Replace a broken step (checked against the flow version), saved as a new version |
| `flow_save` | Save the acts recorded in this session as a flow. Typed values named in `vars` become `%name%` placeholders. An existing name needs `overwrite: true` and its `version` |
| `record_start`, `record_stop` | Record the session as a GIF; `record_stop` returns its path |
| `web_search`, `web_read` | Web search, and reading a URL as markdown without the browser, through fetchira |

Page content (snapshots, text, tab titles, web results) is wrapped in random untrusted-content markers,
so the host model treats it as data.

### Confirmations and the one-connection rule

`druzhe mcp` holds the Chrome connection in its own process. While it runs, it also serves the daemon
socket, so `druzhe snapshot` and other CLI commands share that connection. A plain `druzhe daemon`
that is already running is stopped and replaced. A running dashboard (`druzhe ui`) or a second MCP
session is refused, because only one process may drive Chrome.

Actions from every client (MCP, CLI, dashboard, `druzhe run`) take turns on the tab. A ref is only
valid until the next snapshot by anyone, or a navigation: acting on an older one fails with "stale
ref", so take a new snapshot.

When an action needs your confirmation, it goes to the first channel that can answer: the dashboard
queue or **MCP elicitation** if the host supports it, then the native OS dialog, then the terminal.
Only Claude Code is verified to support elicitation. A host that doesn't, or one that uses protocol
`2026-07-28` (which drops server-initiated requests), falls through to the next channel. If nobody
answers within `confirm_timeout_secs` (default 300), the action is denied.

## Standalone

```sh
druzhe run "fill the contact form at https://example.com/form" --flow contact --var name=Ada
```

Models come from `config.toml`. Keys are written as `env:VAR` and read only when used:

```toml
[providers.anthropic]
kind = "anthropic"                    # also: openai (any OpenAI-compatible API with base_url), openrouter, gemini
api_key = "env:ANTHROPIC_API_KEY"

[tiers]                               # provider/model; "auto" picks the cheapest configured model for the tier
top = "anthropic/claude-sonnet-5-5"
cheap = "auto"
```

With `--flow NAME`, the agent replays that flow when it fits. Otherwise it runs the task and saves the
run under that name.

## CLI

```sh
druzhe [--json] daemon                     # run the daemon in the foreground
druzhe mcp                                 # MCP server on stdio (see above)
druzhe ui [--port N] [--no-open]           # daemon plus the local dashboard; prints its URL
druzhe status | stop                       # daemon and connection status; stop the daemon
druzhe attach [--ws URL | --port N | --user-data-dir DIR | --extension] [--tab ID]
druzhe tabs
druzhe setup                               # install the native messaging host for the extension
druzhe snapshot [-i] [-c] [-s SELECTOR] [-d DEPTH]
druzhe act click @e3                       # one guarded action: click, fill, type, select, check, upload, press, scroll, navigate, wait
druzhe read [TARGET]                       # page text, or one ref or CSS selector
druzhe flow list | show NAME | export NAME [-o FILE] | import FILE | delete NAME
druzhe flow run NAME [--var k=v] [--allow ORIGIN,...]
druzhe run TASK [--flow NAME] [--var k=v] [--allow ORIGIN,...] [--tier-top M] [--tier-cheap M] [--no-overlay] [--record]
druzhe bench TASKS.toml [--out DIR]        # run each task N times and write a cost report (default DIR: docs/bench)
druzhe config path | show
```

`--json` prints raw JSON responses. Most commands start the daemon on demand, so they need no setup.

Uploads read only from the directories in `config.toml`, and origins are allowed by `[guard] allowlist`:

```toml
[guard]
allowlist = ["example.com", "*.example.org"]   # empty: any http(s) origin
upload_dirs = ["~/Documents/cv"]               # empty: refuse every upload
```

Config lives in `~/.config/browser-agent/` and data in `~/.local/share/browser-agent/`, or the
`BAGENT_CONFIG_DIR` and `BAGENT_DATA_DIR` overrides.

## Safety

- **Origins.** Only http(s) URLs are allowed. `about:blank` is allowed only when no allowlist is set.
  Patterns are `example.com` (that host), `*.example.com` (subdomains, not the apex) or a full origin.
- **Secrets.** `profile.toml` values fill `{{profile.key}}` placeholders when an action runs. The model
  never sees them, placeholders never resolve in a URL, and page output is masked back to placeholders.
  A key bound to `origins` fills only on those sites. Any other use asks once per site.
- **Confirmations.** Clicks, key presses and checks that look like commits (submit, publish, send, pay,
  delete and similar) ask first, and so does every upload. The guard judges the element on the page at
  act time and asks when it can't tell. A captcha stops the run and hands over to you.
- **Local services.** The agent never attaches to, reads, acts on or navigates to the dashboard or
  relay ports on loopback. `attach --ws` accepts only loopback WebSocket URLs.
- **Audit.** Every attempt and outcome is appended to `audit.jsonl` in the data dir, with mode 0600.
- **Dashboard.** `druzhe ui` listens on 127.0.0.1 only. Requests need the exact `Host`
  (`127.0.0.1:<port>` or `localhost:<port>`). API calls need a Bearer token that is new for each start;
  the printed URL carries it in a `#token=` fragment, which the page removes from the address bar. Writes
  also need an `Origin` from the same host. Every response has a CSP (`default-src 'self'`),
  `X-Frame-Options: DENY` and `nosniff`.
- **Extension relay.** Chrome starts the native host only for the extension id in the manifest's
  `allowed_origins`, and the host talks to the daemon over a Unix socket with mode 0600. There is no
  network port and no pairing secret. See [docs/adr/0010-native-messaging.md](docs/adr/0010-native-messaging.md).

The full design is in [docs/adr/0006-safety-model.md](docs/adr/0006-safety-model.md) and
[docs/adr/0009-unified-guarded-fail-closed.md](docs/adr/0009-unified-guarded-fail-closed.md).

## Develop

- `scripts/verify.sh` runs fmt, clippy (`-D warnings`), the unit tests, and the webui and extension
  tests.
- `scripts/e2e.sh` runs the live tests against the fixture sites in headless Chrome, then the CLI
  scenarios (learn, replay with 0 LLM calls, heal). It needs Chrome: set `CHROME_PATH`, or the script
  installs Chrome for Testing. `HOST_E2E=1` adds a host-mode run through `claude -p`, which uses your
  Claude subscription.
- The Chrome tests are `#[ignore]` by default, so `cargo test` skips them.
- Plans are in `docs/plans/`, decisions in `docs/adr/`, benchmark method in `docs/bench.md`, and the
  dashboard JSON API in `docs/api.md`.

## Status

v1 is built and tested on the fixture sites. The real-site run (Medium or Substack, and a job board)
is a manual checklist: [docs/h2-checklist.md](docs/h2-checklist.md).

License: Apache-2.0.
