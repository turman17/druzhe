# browser-agent (`bagent`)

An open-source browser agent with a Rust core that does real web tasks in **your own logged-in
Chrome**. It is model-agnostic and runs in two ways:

- **Host mode:** `bagent mcp` is an MCP server for Claude Code, Claude Desktop, Codex, Gemini CLI and
  other MCP hosts. The host model drives the browser, so it runs on the subscription you already pay for.
- **Standalone:** `bagent run` uses your own API keys, with the cheapest model that works for each step.

When a run succeeds, it is saved as a **flow**. A saved flow replays with zero LLM calls. Irreversible
actions (submit, pay, send, delete) always wait for your confirmation, which happens outside the model.
The model has no tool that can approve an action.

## Install

```sh
cargo install --path crates/cli     # installs the `bagent` binary
```

You need Rust stable (pinned by `rust-toolchain.toml`). The `web_search` and `web_read` tools need
fetchira on `PATH`. They are optional and report that they are disabled when
fetchira is missing.

## Connect Chrome

Choose one of these:

1. **Remote-debugging toggle (Chrome 144+).** Open `chrome://inspect/#remote-debugging` and turn it on.
   You only do this once. Chrome then asks you to **Allow** each new connection. `bagent` finds the
   browser through `DevToolsActivePort` in your profile.
2. **Sideloaded extension.** Run `cd extension && npm ci && npm run build`. Then open
   `chrome://extensions`, turn on Developer mode, choose **Load unpacked**, and select `extension/dist`.
   Finally run `bagent pair` and confirm the code that the extension shows.

`bagent attach` connects and lists your tabs, and `bagent status` shows the connection. For a throwaway
browser, start Chrome with `--remote-debugging-port=9222 --user-data-dir=/tmp/bagent-chrome`. Then run
`bagent attach --port 9222`.

## Use it from an MCP host

All four hosts start the same command, `bagent mcp`, over stdio.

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

### Tools

| Tool | What it does |
|---|---|
| `tabs`, `attach` | List tabs; connect and pick a tab |
| `navigate`, `act`, `wait` | Act on snapshot refs (`e3`), CSS selectors or role/name locators; each `act` returns the page diff |
| `snapshot` | Accessibility snapshot with refs; `diff: true` returns only what changed |
| `read` | Visible text of the page or of one element (`max_chars`) |
| `flow_list`, `flow_run` | Saved flows; replay with zero LLM calls. A broken step comes back as `needs_heal` with a fresh snapshot |
| `flow_heal` | Replace a broken step (checked against the flow version), saved as a new version |
| `flow_save` | Save the acts recorded in this session as a flow, with values turned into `%vars%`. An existing name needs `overwrite: true` and its `version` |
| `web_search`, `web_read` | Web search and page reading through fetchira |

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

When an action needs your confirmation, `bagent` asks you through **MCP elicitation** if the host
supports it. Only Claude Code is verified to support it. If the host doesn't, or it uses protocol
`2026-07-28`, which drops server-initiated requests, `bagent` falls back to a native OS dialog and
then to the terminal. If nobody answers before the timeout, the action is denied.

## CLI

```sh
bagent attach                 # connect, list tabs
bagent snapshot -i            # interactive elements with refs
bagent act click @e3          # one guarded action
bagent read                   # page text
bagent flow list | show | run NAME --var k=v | export | import | delete
bagent status | stop
bagent unpair                 # forget the extension pairing (also on the dashboard's Connection page)
```

Uploads read only from the directories in `config.toml`:

```toml
[guard]
upload_dirs = ["~/Documents/cv"]
```

## Develop

`scripts/verify.sh` runs fmt, clippy and the tests. The Chrome tests are ignored by default. Run them
with `CHROME_PATH=/path/to/chrome-for-testing cargo test -- --ignored`. Plans are in `docs/plans/` and
decisions in `docs/adr/`.

License: Apache-2.0.
