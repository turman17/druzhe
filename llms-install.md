# Install Druzhe for this client

Druzhe drives the user's own Chrome through an MCP server (`druzhe mcp`) and a Chrome extension.
Requires macOS or Linux. Keep existing client settings; if Druzhe is already connected, check it with
`druzhe status` before installing again.

## 1. The binary

Pick one:

```sh
brew trust turman17/tap; brew install turman17/tap/druzhe
curl -fsSL https://raw.githubusercontent.com/turman17/druzhe/main/install.sh | sh
```

`npx -y druzhe <command>` also works where Node.js is installed.

## 2. Connect the clients

```sh
druzhe connect --print   # show what would change
druzhe connect --yes     # every detected client: MCP server + Druzhe skill, and the extension's native host
```

It covers Claude Code, Codex, Gemini CLI and Antigravity, and installs the Druzhe skill (when to use
Druzhe and how) into each client's skills folder. A user at a terminal can instead run `druzhe`,
which opens the dashboard and does the same. Or connect one client by hand; choose one route per
client to avoid duplicate servers:

| Client | Install |
| --- | --- |
| Claude Code | `claude plugin marketplace add turman17/druzhe`, then `claude plugin install druzhe@druzhe`; or `claude mcp add --scope user druzhe -- druzhe mcp` |
| Codex | `codex plugin marketplace add turman17/druzhe`; or `codex mcp add druzhe -- druzhe mcp` |
| Gemini CLI | `gemini extensions install https://github.com/turman17/druzhe`; or `gemini mcp add -s user druzhe druzhe mcp` |
| Antigravity | From a checkout: `agy plugin install ./integrations/antigravity` |
| Cline | In `cline_mcp_settings.json` (Cline → MCP Servers → Configure): `"druzhe": {"command": "npx", "args": ["-y", "druzhe@latest", "mcp"]}` |
| Cursor, VS Code | The install badges in the README, or any client: command `druzhe`, args `["mcp"]` |

`druzhe setup` installs only the native host for the extension, if you skip `connect`.

## 3. The Chrome extension (the user does this)

Ask the user to add the Druzhe extension from the Chrome Web Store:
https://chromewebstore.google.com/detail/druzhe/oemdeijodppippofjpfebpjdbomgocln
(From a checkout: `npm --prefix extension ci && npm --prefix extension run build`, then **Load
unpacked** `extension/dist` in `chrome://extensions`.) Without the extension, Chrome 144+ can be attached
directly; see [docs/setup.md](docs/setup.md#without-the-extension).

## 4. Check

Restart the client, then ask for a small read-only task (for example "what's the top story on
news.ycombinator.com"). `druzhe status` shows the daemon and the Chrome connection.

## Rules for agents

- Never approve a held action for the user; approvals are theirs (popup, side panel, dashboard or
  the host's prompt).
- On a CAPTCHA or any human check, call `wait_for_user`; never try to solve it.
- API keys (standalone mode only) go in the user's environment, never in chat.
