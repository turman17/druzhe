# browser-agent (`bagent`)

An open-source browser agent with a Rust core that does real web tasks in **your own logged-in
Chrome**. It is model-agnostic and runs in two ways:

- **Host mode:** `bagent mcp` is an MCP server for Claude Code, Claude Desktop, Codex, Gemini CLI and
  other MCP hosts. The host model drives the browser, so it runs on the subscription you already pay for.
- **Standalone:** `bagent run` uses your own API keys. It plans on a top-tier model and runs each step
  on the cheapest tier that works.

When a run succeeds, it is saved as a **flow**. A saved flow replays with zero LLM calls. Actions that
look irreversible (submit, pay, send, delete, uploads) wait for your confirmation, which happens outside
the model. The model has no tool that can approve an action.

## Install

```sh
cargo install --path crates/cli --locked     # installs the `bagent` binary
bagent --version
```

You need Rust stable (pinned by `rust-toolchain.toml`). The `web_search` and `web_read` tools need
fetchira on `PATH`. Without it they report that they are disabled.

## Connect Chrome

Choose one of these:

1. **Remote-debugging toggle (Chrome 144+).** Open `chrome://inspect/#remote-debugging` and turn it on.
   You only do this once. Chrome then asks you to **Allow** each new connection. `bagent` finds the
   browser through `DevToolsActivePort` in your profile.
2. **Sideloaded extension.** Run `cd extension && npm ci && npm run build`. Then open
   `chrome://extensions`, turn on Developer mode, choose **Load unpacked**, and select `extension/dist`.
   Run `bagent setup` once to install the native messaging host. The extension then connects by itself
   when you open Chrome; there is no pairing step.

`bagent attach` connects and lists your tabs, and `bagent status` shows the connection. For a throwaway
browser, start Chrome with `--remote-debugging-port=9222 --user-data-dir=/tmp/bagent-chrome`. Then run
`bagent attach --port 9222`.

## Use it from an MCP host

All four hosts start the same command, `bagent mcp`, over stdio. `bagent setup --host claude` (or
`codex`, `gemini`) runs the matching command below for you; add `--print` to only show it.

**Claude Code**

```sh
claude mcp add --transport stdio --scope user bagent -- bagent mcp
```

**Claude Desktop.** Edit `~/Library/Application Support/Claude/claude_desktop_config.json` on macOS or
`%APPDATA%\Claude\claude_desktop_config.json` on Windows, then restart the app. Use the absolute path
to `bagent` if the app can't find it on `PATH`.

```json
{ "mcpServers": { "bagent": { "command": "bagent", "args": ["mcp"] } } }
```

**Codex CLI.** Run `codex mcp add bagent -- bagent mcp`, or add this to `~/.codex/config.toml`:

```toml
[mcp_servers.bagent]
command = "bagent"
args = ["mcp"]
```

**Gemini CLI.** Run `gemini mcp add -s user bagent bagent mcp`, or add this to `~/.gemini/settings.json`:

```json
{ "mcpServers": { "bagent": { "command": "bagent", "args": ["mcp"] } } }
```

These snippets were checked against each host's docs on 2026-12-01. The Claude Desktop snippet comes
from the MCP project's local-server guide (modelcontextprotocol.io), not from Anthropic's own docs.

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
`bagent ui` while the session is open: the dashboard comes from that session (live view, steps, approvals).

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

`bagent mcp` holds the Chrome connection in its own process. While it runs, it also serves the daemon
socket, so `bagent snapshot` and other CLI commands share that connection. A plain `bagent daemon`
that is already running is stopped and replaced. A running dashboard (`bagent ui`) or a second MCP
session is refused, because only one process may drive Chrome.

Actions from every client (MCP, CLI, dashboard, `bagent run`) take turns on the tab. A ref is only
valid until the next snapshot by anyone, or a navigation: acting on an older one fails with "stale
ref", so take a new snapshot.

When an action needs your confirmation, it goes to the first channel that can answer: the dashboard
queue or **MCP elicitation** if the host supports it, then the native OS dialog, then the terminal.
Only Claude Code is verified to support elicitation. A host that doesn't, or one that uses protocol
`2026-07-28` (which drops server-initiated requests), falls through to the next channel. If nobody
answers within `confirm_timeout_secs` (default 300), the action is denied.

## Standalone

```sh
bagent run "fill the contact form at https://example.com/form" --flow contact --var name=Ada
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
bagent [--json] daemon                     # run the daemon in the foreground
bagent mcp                                 # MCP server on stdio (see above)
bagent ui [--port N] [--no-open]           # daemon plus the local dashboard; prints its URL
bagent status | stop                       # daemon and connection status; stop the daemon
bagent attach [--ws URL | --port N | --user-data-dir DIR | --extension] [--tab ID]
bagent tabs
bagent setup                               # install the native messaging host for the extension
bagent snapshot [-i] [-c] [-s SELECTOR] [-d DEPTH]
bagent act click @e3                       # one guarded action: click, fill, type, select, check, upload, press, scroll, navigate, wait
bagent read [TARGET]                       # page text, or one ref or CSS selector
bagent flow list | show NAME | export NAME [-o FILE] | import FILE | delete NAME
bagent flow run NAME [--var k=v] [--allow ORIGIN,...]
bagent run TASK [--flow NAME] [--var k=v] [--allow ORIGIN,...] [--tier-top M] [--tier-cheap M] [--no-overlay] [--record]
bagent bench TASKS.toml [--out DIR]        # run each task N times and write a cost report (default DIR: docs/bench)
bagent config path | show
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
- **Dashboard.** `bagent ui` listens on 127.0.0.1 only. Requests need the exact `Host`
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
