# Dashboard API (v1)

Contract between `bagent ui` (W1, `crates/cli/src/ui.rs`) and the web UI in `webui/`. The UI's
only client is `webui/src/lib/api.js`; mock mode (`?mock=1`) serves the same shapes from
`webui/mock/*.json`. Field names follow `crates/core` serde output (snake_case).

## Transport and auth
- Loopback only. `bagent ui` prints `http://127.0.0.1:<port>/#token=<token>`.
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
| GET | `/api/runs/{id}/screenshot` | | `image/png` or `image/jpeg`; 404 if none |
| GET | `/api/confirmations` | | `Confirmation[]` (pending only, oldest first) |
| POST | `/api/confirmations/{id}` | `{ "decision": "approve" \| "deny" }` | `{ "id", "decision" }` |
| GET | `/api/flows` | | `FlowSummary[]` |
| GET | `/api/flows/{id}` | | `FlowDetail` |
| PUT | `/api/flows/{id}/vars` | `{ "defaults": { name: value } }` | `FlowDetail` |
| DELETE | `/api/flows/{id}` | | `{ "id" }` |
| GET | `/api/flows/{id}/export` | | `Flow` (core JSON, as `bagent flow export`) |
| POST | `/api/flows/import` | `Flow` | `FlowSummary` (409 if id+version exists) |
| POST | `/api/flows/{id}/run` | `{ "vars": { name: value } }` | `{ "run_id" }` |
| GET | `/api/audit?q=&kind=&outcome=&run_id=&since=&limit=200` | | `{ "entries": AuditEntry[], "total" }` |
| GET | `/api/usage?days=30` | | `Usage` |
| GET | `/api/settings` | | `Settings` |
| PUT | `/api/settings` | `Settings` | `Settings` (400 if an `api_key` is not an `env:` ref) |
| GET | `/api/connection` | | `Connection` |
| PUT | `/api/connection` | `{ "mode": "auto_connect" \| "extension" }` | `Connection` |
| POST | `/api/connection/pair` | `{ "code": "ABCD-1234" }` | `Connection` (400 on a bad code) |
| POST | `/api/connection/tabs/{id}/attach` | `{}` | `Connection` |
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
Settings      { providers: Provider[], tiers: { cheap, top, vision }, allowlist: Allowlist }
Provider      { id, kind: "anthropic"|"openai"|"openrouter"|"ollama"|"gemini", base_url: string|null,
                api_key: "env:NAME"|null, key_present }   // key_present: the env var is set (read-only)
                // tiers.*: "auto" or "<provider id>/<model>"
Allowlist     { default_origins: string[], ask_on_new_origin }
Connection    { mode: "auto_connect"|"extension", status: ConnectionStatus, chrome: { version, endpoint } | null,
                extension: { paired, version, last_seen } | null, pairing_required, tabs: Tab[] }
ConnectionStatus "connected"|"connecting"|"disconnected"|"pairing"
Tab           { id, title, url, attached }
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
| `connection` | `Connection` |
