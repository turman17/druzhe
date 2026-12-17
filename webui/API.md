# Dashboard API (v1)

Contract between `druzhe ui` (W1, `crates/cli/src/ui.rs`) and the web UI in `webui/`. The UI's
only client is `webui/src/lib/api.js`; mock mode (`?mock=1`) serves the same shapes from
`webui/mock/*.json`. Field names follow `crates/core` serde output (snake_case).

## Transport and auth
- Loopback only. `druzhe ui` prints `http://127.0.0.1:<port>/#token=<token>`.
- The UI reads the token from the URL fragment once, keeps it in `sessionStorage`, strips the
  fragment, and sends `Authorization: Bearer <token>` on every request, SSE included. The token
  is never put in a query string.
- Server checks: token on every `/api/*` route, `Host` is `127.0.0.1:<port>` or `localhost:<port>`,
  and `Origin` matches on non-GET requests.
- Bodies are JSON (`content-type: application/json`). Errors are non-2xx with `{"error": "..."}`.
  `401` means a stale or missing token (the UI asks the user to reopen the printed URL).
- Times are unix seconds (`i64`), money is USD as a float, ids are strings.

## Endpoints
| Method | Path | Body | Response |
|---|---|---|---|
| GET | `/api/status` | | `Status` |
| GET | `/api/runs?limit=20` | | `RunSummary[]` (newest first) |
| GET | `/api/runs/current` | | `{ "run": Run \| null }` |
| GET | `/api/runs/{id}` | | `Run` |
| POST | `/api/runs/{id}/stop` | `{}` | `Run` (409 when nothing could be stopped: host actions have no daemon run) |
| GET | `/api/runs/current/screencast` | | `text/event-stream` of `frame` events (below) |
| GET | `/api/runs/{id}/screenshot` | | `image/jpeg`: the newest live-view frame seen during the run (up to 5s after it ended); 404 if none |
| GET | `/api/runs/{id}/recording` | | `image/gif` from `data_dir/recordings/<id>.gif`; 404 if none, 400 for an id outside `[A-Za-z0-9_.-]` |
| GET | `/api/attention` | | `Attention[]`, oldest first: the human checks the user must solve in a tab, and notices (blocks only the user can fix) |
| POST | `/api/attention/{id}/fix` | | `{ fixed: id }`: the fix button of an open `allowlist` ("Allow this site": adds the blocked site to the allowlist), `restricted_page` ("Done, continue") or `upload_folder` ("Allow this folder": adds the folder to `upload_dirs`; 400 when `site` is empty, i.e. no folder is offered) notice; 400 for any other |
| POST | `/api/attention/{id}/decline` | | `{ declined: id }`: "Not now" on an open notice (any notice kind); the waiting action fails as declined. 400 for a human check or a closed id |
| GET | `/api/confirmations` | | `Confirmation[]` (pending only, oldest first) |
| POST | `/api/confirmations/{id}` | `{ "decision": "approve" \| "deny", "remember"?: "allow" \| "ask" }` | `{ "id", "decision" }` (`remember` saves a per-site choice for the element) |
| GET | `/api/flows` | | `FlowSummary[]` |
| GET | `/api/flows/{id}` | | `FlowDetail` |
| PUT | `/api/flows/{id}/vars` | `{ "defaults": { name: value } }` | `FlowDetail` |
| DELETE | `/api/flows/{id}` | | `{ "id" }` |
| GET | `/api/flows/{id}/export` | | `Flow` (core JSON, as `druzhe flow export`) |
| POST | `/api/flows/import` | `Flow` | `FlowSummary` (409 if id+version exists) |
| POST | `/api/flows/{id}/run` | `{ "vars": { name: value } }` | `{ "run_id" }` |
| PUT | `/api/flows/{id}/schedule` | `{ "schedule": Schedule \| null }` | `FlowSummary` (400 for a bad spec; null turns it off) |
| GET | `/api/recaps?limit=20` | | `Recap[]` (newest first) |
| GET | `/api/audit?q=&kind=&outcome=&run_id=&since=&limit=200` | | `{ "entries": AuditEntry[], "total" }` |
| GET | `/api/usage?days=30` | | `Usage` |
| GET | `/api/overview?period=today\|7d\|30d\|all` | | `Overview` (the dashboard's first page; shape in `docs/api.md`, 400 for another period) |
| GET | `/api/settings` | | `Settings` |
| PUT | `/api/settings` | `Settings` | `Settings` (400 if an `api_key` is not an `env:` ref, or a newly added `upload_dirs` entry is not an existing absolute or `~/` folder, or is the root, the home folder, a hidden folder in it, or Druzhe's own folders) |
| GET | `/api/updates` | | `UpdateStatus` |
| POST | `/api/updates/check` | `{}` | `UpdateStatus` (asks GitHub now; nothing when `updates.check` is off) |
| POST | `/api/updates/install` | `{}` | `UpdateStatus` (starts the update; progress comes as `update` events, and on success the process restarts on the new binary) |
| GET | `/api/profile` | | `{ "keys": string[] }` (names only) |
| GET | `/api/profile/{key}` | | `{ "key", "value" }` (the user pressed Show; 400 if missing) |
| PUT | `/api/profile/{key}` | `{ "value" }` | `{ "keys" }` (keeps the sites the key is bound to; 400 for a bad key) |
| DELETE | `/api/profile/{key}` | | `{ "keys" }` (400 if missing) |
| GET | `/api/learned` | | `Learned[]` |
| DELETE | `/api/learned/{key}` | | `{ "key" }` (404 if not remembered) |
| GET | `/api/connection` | | `Connection` |
| PUT | `/api/connection` | `{ "mode": "auto_connect" \| "extension" }` | `Connection` |
| POST | `/api/connection/tabs/{id}/attach` | `{}` | `Connection` |
| POST | `/api/connection/tabs/{id}/release` | `{}` | `Connection` (extension: detaches the tab and drops its grant; an agent tab is closed) |
| GET | `/api/agents` | | `Agents` |
| POST | `/api/agents/connect` | `{ "hosts"?: AgentId[] }` (default: every agent found) | `Agents` + `{ results: AgentOutcome[], native_host: { ok, error? } }`; 400 for an unknown id |
| POST | `/api/agents/disconnect` | `{ "hosts": AgentId[] }` (required) | `Agents` + `{ results: AgentOutcome[] }` |
| GET | `/api/events` | | `text/event-stream` (below) |

## Types
```
Status        { version, connection: ConnectionStatus, run: RunSummary|null, pending_confirmations }
RunSummary    { id, task, status: RunStatus, mode: "standalone"|"host"|"replay", flow_id?, started_at, ended_at?, totals: Totals }
RunStatus     "running"|"waiting_confirm"|"done"|"failed"|"stopped"
Run           RunSummary + { origin, steps: RunStep[], snapshot: SnapshotText|null, has_screenshot }
RunStep       { n, at, tier: "replay"|"cheap"|"top"|"vision", model: string|null, action: core::Action,
                summary, status: "ok"|"failed"|"healed"|"running"|"waiting_confirm"|"denied"|"unanswered",
                input_tokens, output_tokens, cache_read_tokens, cost_usd, duration_ms, error? }
Totals        { llm_calls, input_tokens, output_tokens, cost_usd }
SnapshotText  { url, title, text }                       // core::Snapshot minus refs
Confirmation  { id, run_id, created_at, summary, origin, reason,  // core::ConfirmRequest +
                action: core::Action, unresolved: string[],       // placeholders still unresolved
                sending?: core::Sending }                         // { method, url, fields: [{name, value}], truncated }
FlowSummary   { id, name, version, url_patterns, vars, step_count, runs, last_run_at, updated_at, schedule: Schedule|null }
FlowDetail    { flow: core::Flow, var_defaults: {name: value}, versions: FlowVersion[], schedule: Schedule|null }
Schedule      "hourly" | "daily HH:MM"                   // 24h local time, as flows.toml stores it
Recap         core::RelayMsg::RunRecap fields + { ended_at }  // { task_id, title, steps, wall_ms, tokens?, cost_usd?, flow?, gif?, ended_at }
FlowVersion   { version, updated_at, change }            // change: "recorded" | "healed step 3" | ...
AuditEntry    { id, at, run_id, kind: "action"|"navigate"|"confirm"|"blocked"|"flow"|"error",
                origin, summary, tier: Tier|null, outcome: "ok"|"failed"|"approved"|"denied"|"unanswered"|"blocked" }
Usage         { days, by_task: UsageRow[], by_day: UsageRow[] }
UsageRow      { key, label, runs, llm_calls, input_tokens, output_tokens, cost_usd, replay_steps, llm_steps }
                // by_task: key = run_id, label = task; by_day: key = label = "YYYY-MM-DD"
Settings      { providers: Provider[], tiers: { cheap, top, vision }, allowlist: Allowlist, read_agent_logs, native_dialog,
                upload_dirs: string[], approvals_mode: "ask"|"off", trusted_sites: string[], any_tab,
                background, close_tabs_when_done, agents: AgentAccess[], profile_keys: string[], updates: { check, auto_install } }
                // upload_dirs: as in config.toml (absolute or ~/); on PUT every field is optional (absent
                // keeps it; each Settings section sends only what it changed) and agents lists only the
                // changed ones ({ id, access }); profile_keys is read-only. any_tab is [chrome] any_tab,
                // which the extension's "Any tab" switch also edits. background and close_tabs_when_done
                // are [chrome] background and close_tabs_when_done.
UpdateStatus  { current, latest: string|null, url: string|null, checked_at_ms: number|null, available,
                progress: string|null, error: string|null, check, auto_install,
                extension: { version, unpacked } | null, extension_outdated }
                // extension_outdated: an unpacked extension older than the program (Chrome won't update it)
AgentAccess   { id: "claude"|"codex"|"gemini"|"agy"|"cursor"|"other"|"run", label, access: "act"|"read"|"off" }
Provider      { id, kind: "anthropic"|"openai"|"openrouter"|"ollama"|"gemini", base_url: string|null,
                api_key: "env:NAME"|null, key_present }   // key_present: the env var is set (read-only)
                // tiers.*: "auto" or "<provider id>/<model>"
Allowlist     { default_origins: string[] }   // outside a non-empty list is blocked
Learned       { key, origin, role, name, kind: "ui_only"|"commits", last?: "POST /path", seen,
                user?: "allow"|"ask" }                   // user: the override from an approval
Connection    { mode: "auto_connect"|"extension", status: ConnectionStatus, chrome: { version, endpoint } | null,
                extension: { connected, version, last_seen, host_installed } | null, tabs: Tab[] }
ConnectionStatus "connected"|"connecting"|"disconnected"|"not_set_up"|"waiting"
                 (extension mode: not_set_up = no native host manifest, waiting = installed but no link)
Tab           { id, title, url, active, owner: "agent"|"user"|null, name: string|null }   // owner: extension mode, a tab Druzhe may use
Agents        { first_run, agents: Agent[], extension: { store_url: string|null } }
                // first_run: no connect yet; the UI opens on Welcome, which connects by itself
Agent         { id: AgentId, label, present, mcp: bool|null, old_mcp, skill: { path, installed, foreign }|null, hint }
                // mcp null: Cursor (skill only); skill null: Antigravity (MCP only); old_mcp: a
                // `bagent` entry is still registered (connect removes it once `druzhe` is in)
AgentId       "claude"|"codex"|"gemini"|"agy"|"cursor"
AgentOutcome  { id, label, mcp: "added"|"kept"|"removed"|"absent"|"failed"|null,
                skill: "installed"|"updated"|"kept"|"removed"|"shared"|"absent"|"failed"|null,
                not_found, steps: { what, detail, error? }[] }
                // MCP changes run the host's own `mcp add`/`mcp remove`; each step is written to
                // the audit log as a timing line of the task "connect agents"
```

## Events (`GET /api/events`)
Standard SSE (`event:` + one JSON `data:` line). Sent with the Bearer header, so the UI reads it with
`fetch` + a stream parser, not `EventSource`. The server sends `: ping` comments every 15s.

| event | data |
|---|---|
| `run_step` | `{ run_id, step: RunStep }` (new or updated step, matched by `n`) |
| `run_status` | `{ run_id, status, totals, snapshot?, has_screenshot? }` (also sent when a run starts) |
| `confirmation` | `Confirmation` (new pending item) |
| `confirmation_resolved` | `{ id, decision: "approve"\|"deny"\|"expired" }` |
| `attention` | `Attention` (`{ id, kind, site, message, tab_id }`; kind `captcha`, `check`, or a notice: `file_access`, `restricted_page`, `allowlist`, `tab_access`, `upload_folder`; for `upload_folder`, `site` is the folder "Allow this folder" adds, shown with `~`, or empty when none is offered) |
| `attention_resolved` | `{ id }` |
| `connection` | `Connection` |
| `run_recap` | `Recap` (a task finished) |
| `update` | `UpdateStatus` (a check found a release, or an update's progress) |
| `settings` | `{ approvals_mode: "ask"\|"off" }` (settings changed here, by the extension's "Any tab", or by a notice fix) |

## Live view (`GET /api/runs/current/screencast`)
Same transport and auth as `/api/events` (Bearer header, `fetch` + stream parser). The server runs
`Page.startScreencast` on the attached tab only while at least one of these streams (or a recording)
is open, and follows tab switches. A new stream first gets the newest frame, if any. Slow clients
skip frames rather than queue them.

| event | data |
|---|---|
| `frame` | `{ jpeg, width, height, at }`: `jpeg` is base64 JPEG (quality 60, at most 1280 px), `at` unix ms when sent |

## Recordings
`druzhe run --record`, the MCP tools `record_start { name? }` / `record_stop`, write a GIF (6 fps,
at most 960 px wide, at most 90 s) to `data_dir/recordings/<run>.gif`; `record_stop` returns its path.
`druzhe run` names its GIF by the daemon run id, which `GET /api/runs/{id}/recording` looks up for the
dashboard run `id`.
