# Set up Druzhe in your host

Running `druzhe` in a terminal opens the dashboard, which connects every agent it finds (MCP server
and the Druzhe skill) and shows the result; `druzhe connect --yes` does the same without the
dashboard. By hand, every host starts the same command, `druzhe mcp`, over stdio:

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

## Without the extension

Chrome 144+ can be driven directly: open `chrome://inspect/#remote-debugging` and turn it on once;
Chrome then asks you to **Allow** each new connection. `druzhe attach` connects and lists your tabs,
`druzhe status` shows the connection. For a throwaway browser, start Chrome with
`--remote-debugging-port=9222 --user-data-dir=/tmp/druzhe-chrome` and run `druzhe attach --port 9222`.

## Tabs

Ask for anything in the host app ("check which Jira tasks are assigned to me", "write a post and
publish it on Hacker Noon"). The agent opens its **own tabs** in a "Druzhe" tab group and works there
(`tab_open`, `tab_switch`, `tab_close`). It uses one of your tabs only when you attach it from the
Druzhe popup, or when you turn on **Any tab** there. The extension enforces this, so the model can't
change it. It closes only tabs it opened. For open-ended requests it reports what it found and asks
which items to start, and it always asks before publishing, sending, submitting, paying or deleting.
In direct mode (no extension) the same rule comes from `[chrome] any_tab` in the config.

## CAPTCHAs

Druzhe never solves CAPTCHAs. When one appears it brings that tab to the front and asks you: a Chrome
notification ("Druzhe needs you: solve the check on <site>"), the amber icon and the popup's **Go to tab**,
and a banner on the dashboard. Solve it, and Druzhe notices and continues by itself (it waits up to 5 minutes).
