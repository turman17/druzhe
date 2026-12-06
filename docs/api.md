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
| POST | `/api/runs/{id}/stop` | `{}` | `Run` |
| GET | `/api/runs/current/screencast` | | `text/event-stream` of `frame` events (below) |
| GET | `/api/runs/{id}/screenshot` | | `image/jpeg`: the newest live-view frame seen during the run (up to 5s after it ended); 404 if none |
| GET | `/api/runs/{id}/recording` | | `image/gif` from `data_dir/recordings/<id>.gif`; 404 if none, 400 for an id outside `[A-Za-z0-9_.-]` |
| GET | `/api/confirmations` | | `Confirmation[]` (pending only, oldest first) |
| POST | `/api/confirmations/{id}` | `{ "decision": "approve" \| "deny" }` | `{ "id", "decision" }` |
| GET | `/api/flows` | | `FlowSummary[]` |
| GET | `/api/flows/{id}` | | `FlowDetail` |
| PUT | `/api/flows/{id}/vars` | `{ "defaults": { name: value } }` | `FlowDetail` |
| DELETE | `/api/flows/{id}` | | `{ "id" }` |
| GET | `/api/flows/{id}/export` | | `Flow` (core JSON, as `druzhe flow export`) |
| POST | `/api/flows/import` | `Flow` | `FlowSummary` (409 if id+version exists) |
| POST | `/api/flows/{id}/run` | `{ "vars": { name: value } }` | `{ "run_id" }` |
| GET | `/api/audit?q=&kind=&outcome=&run_id=&since=&limit=200` | | `{ "entries": AuditEntry[], "total" }` |
| GET | `/api/usage?days=30` | | `Usage` |
| GET | `/api/overview?period=today\|7d\|30d\|all` | | `Overview` (below; default 30d, 400 for another period) |
| GET | `/api/settings` | | `Settings` |
| PUT | `/api/settings` | `Settings` | `Settings` (400 if an `api_key` is not an `env:` ref) |
| GET | `/api/connection` | | `Connection` |
| PUT | `/api/connection` | `{ "mode": "auto_connect" \| "extension" }` | `Connection` |
| POST | `/api/connection/tabs/{id}/attach` | `{}` | `Connection` |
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
                summary, status: "ok"|"failed"|"healed"|"running"|"waiting_confirm"|"denied",
                input_tokens, output_tokens, cache_read_tokens, cost_usd, duration_ms, error? }
Totals        { llm_calls, input_tokens, output_tokens, cost_usd }
SnapshotText  { url, title, text }                       // core::Snapshot minus refs
Confirmation  { id, run_id, created_at, summary, origin, reason,  // core::ConfirmRequest +
                action: core::Action, unresolved: string[] }      // placeholders still unresolved
FlowSummary   { id, name, version, url_patterns, vars, step_count, runs, last_run_at, updated_at }
FlowDetail    { flow: core::Flow, var_defaults: {name: value}, versions: FlowVersion[] }
FlowVersion   { version, updated_at, change }            // change: "recorded" | "healed step 3" | ...
AuditEntry    { id, at, run_id, kind: "action"|"navigate"|"confirm"|"blocked"|"flow"|"error",
                origin, summary, tier: Tier|null, outcome: "ok"|"failed"|"approved"|"denied"|"blocked" }
Usage         { days, by_task: UsageRow[], by_day: UsageRow[] }
UsageRow      { key, label, runs, llm_calls, input_tokens, output_tokens, cost_usd, replay_steps, llm_steps }
                // by_task: key = run_id, label = task; by_day: key = label = "YYYY-MM-DD"
Settings      { providers: Provider[], tiers: { cheap, top, vision }, allowlist: Allowlist,
                read_agent_logs }  // read token usage from the agents' session logs (default true);
                                   // omitted on PUT keeps the current value
Provider      { id, kind: "anthropic"|"openai"|"openrouter"|"ollama"|"gemini", base_url: string|null,
                api_key: "env:NAME"|null, key_present }   // key_present: the env var is set (read-only)
                // tiers.*: "auto" or "<provider id>/<model>"
Allowlist     { default_origins: string[] }   // outside a non-empty list is blocked
Connection    { mode: "auto_connect"|"extension", status: ConnectionStatus, chrome: { version, endpoint } | null,
                extension: { connected, version, last_seen, host_installed } | null, tabs: Tab[] }
ConnectionStatus "connected"|"connecting"|"disconnected"|"not_set_up"|"waiting"
                 (extension mode: not_set_up = no native host manifest, waiting = installed but no link)
Tab           { id, title, url, attached }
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

## Overview (`GET /api/overview?period=`)
The dashboard's first page. Fixed contract between the API and the UI:
```json
{
  "period": "30d",
  "from_ms": 0, "to_ms": 0,
  "usage_source": "logs",            // "logs" (agents' session logs read) | "estimate" (toggle off / no logs)
  "tiles": {
    "tasks":     { "total": 0, "done": 0, "failed": 0, "stopped": 0, "success_rate": 0.0 },
    "tokens":    { "input": 0, "output": 0, "cache_read": 0, "cache_write": 0, "cost_usd": 0.0,
                   "estimated": false,
                   "by_agent": [ { "agent": "Claude Code", "input": 0, "output": 0, "cache_read": 0, "cache_write": 0, "cost_usd": 0.0 } ] },
    "approvals": { "asked": 0, "approved": 0, "denied": 0, "auto_allowed": 0, "median_answer_ms": null },
    "saved":     { "flow_replays": 0, "model_calls_saved": 0, "cost_saved_usd": 0.0, "browser_minutes": 0.0 }
  },
  "by_day": [ { "day": "2026-12-03", "tasks": 0, "cost_usd": 0.0,
                "by_agent": [ { "agent": "Claude Code", "tasks": 0, "cost_usd": 0.0 } ] } ],
  "tasks": [ {
      "id": "string", "started_ms": 0, "ended_ms": 0,
      "agent": "Claude Code",          // Claude Code | Codex | Gemini CLI | Antigravity | Cursor | Standalone | Unknown
      "title": "first 80 chars of the user's request, or null",
      "sites": ["larchwick.test"],
      "steps": 0, "tokens_in": 0, "tokens_out": 0, "cost_usd": 0.0, "estimated": false,
      "duration_ms": 0,
      "approvals": { "approved": 0, "denied": 0 },
      "outcome": "done",               // done | failed | stopped | running
      "recap_id": null, "flow": null
  } ],                                 // newest first, at most 50
  "sites": [ { "site": "larchwick.test", "tasks": 0, "approvals": 0, "denied": 0 } ],   // top 10
  "agents": [ { "agent": "Claude Code", "connected": true, "last_used_ms": null } ]
}
```
Rules: numbers are 0 (not null) when nothing happened, except `median_answer_ms`, `last_used_ms`,
`title`, `recap_id`, `flow`. `estimated: true` marks a figure from Druzhe's own output size (chars/4)
instead of the agent's logs. No assistant text and no tool output ever appear in this response.

How it is built:
- Periods start at a UTC midnight (`today`, `7d` = 7 days, `30d` = 30 days); `by_day` has one row per
  UTC day of the period.
- A host task is the MCP calls of one MCP server process (`calls.jsonl`: tool, time, client, output
  size; never arguments or output) with no gap over 10 minutes; older data without call lines is
  grouped from audit lines the same way. Agent: the MCP `clientInfo.name`. Outcome: `stopped` if the
  user pressed Stop, `running` if its last call ended under 45 s ago, else `failed`/`done` by its last
  call. `druzhe run` tasks are `Standalone`, with their exact usage from agent-runs.jsonl.
- Tokens: Claude Code (`~/.claude/projects/*/*.jsonl` and subagents) and Codex
  (`~/.codex/sessions/**/rollout-*.jsonl`): each model call that called a `druzhe`/`bagent` tool,
  plus the call after it (which reads the result), matched to a task by agent and time. Only model,
  usage, tool names and timestamps are read; parsed results are cached without text in
  `usage-cache.json` by file and modified time. Priced at list prices (`crates/llm/src/pricing.rs`);
  an unknown model costs 0. Other hosts, and all with `read_agent_logs` off: estimated, unpriced.
- `tokens_in` = input + cache read + cache write. `title` is read from the log on each request and
  never stored.
- Approvals: audit decisions in the period (`asked` = approved + denied, `auto_allowed` = allowed by a
  learned button). `median_answer_ms`: from `answers.jsonl`, human answers only (not timeouts).
- Saved: flow replays from the flow store; each replayed (not healed) step is a model call saved, at
  the average logged cost per step. `browser_minutes`: the time Druzhe's tools ran.

## Events (`GET /api/events`)
Standard SSE (`event:` + one JSON `data:` line). Sent with the Bearer header, so the UI reads it with
`fetch` + a stream parser, not `EventSource`. The server sends `: ping` comments every 15s.

| event | data |
|---|---|
| `run_step` | `{ run_id, step: RunStep }` (new or updated step, matched by `n`) |
| `run_status` | `{ run_id, status, totals, snapshot?, has_screenshot? }` (also sent when a run starts) |
| `confirmation` | `Confirmation` (new pending item) |
| `confirmation_resolved` | `{ id, decision: "approve"\|"deny"\|"expired" }` |
| `connection` | `Connection` |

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
