# Safety

- **Origins.** Only http(s) URLs are allowed. `about:blank` is allowed only when no allowlist is set.
  Patterns are `example.com` (that host), `*.example.com` (subdomains, not the apex) or a full origin.
- **Secrets.** `profile.toml` values fill `{{profile.key}}` placeholders when an action runs. The model
  never sees them, placeholders never resolve in a URL, and page output is masked back to placeholders.
  A key bound to `origins` fills only on those sites. Any other use asks once per site.
- **Confirmations.** Clicks and key presses run with outgoing requests held. The first request that
  would send data (a POST, a form submit, a publish) is held, and you see its method, site and fields
  before it goes; deny cancels it. Submits that open a new tab, service-worker pages and every upload
  ask first. A click that sent nothing is remembered as safe for that site. A CAPTCHA is handed to you.
  See [adr/0014-hold-requests.md](adr/0014-hold-requests.md).
- **Approval modes and trusted sites.** By default Druzhe asks before anything that sends data.
  On a trusted site (`[approvals] trusted_sites`, allowlist pattern syntax; a pattern without a
  scheme trusts https only, plain http needs `http://host`) the click still runs with its requests
  held, and a held request goes out without asking only when the clicked element's own frame and
  that request's destination are both trusted. A frame from another site, a request to another
  site, a browser that can't hold requests, or a button you chose to "always ask" asks as usual.
  What went out unasked is audited `approved` with "sent without asking (trusted site)", and the
  side panel step says so. "Don't ask me (all sites)" (`[approvals] mode = "off"`, off by default)
  skips every such question, audited as "approvals off"; turning it on takes a confirmation in the
  extension or the dashboard, and while it is on the toolbar icon shows an amber OFF badge (kept
  while the daemon is away) and the popup, side panel and dashboard show an "Approvals off"
  banner. Neither skips anything else: the allowlist, upload folders, the local-service fence and
  CAPTCHA handover still apply, a profile key on a site it is not bound to still asks, and profile
  values still never reach the model. Changes apply to the next action, also mid-run.
- **Agent access.** Each agent has **Can act** (default), **Read only** or **Off**
  (`[agents.<id>] access = "act" | "read" | "off"`; ids `claude`, `codex`, `gemini`, `agy`,
  `cursor`, `other` for any other MCP client, and `run` for `druzhe run`). The MCP host is matched
  by the exact `clientInfo.name` it reports (`claude-code`, `codex-mcp-client`,
  `gemini-cli-mcp-client`, ...); any other name is "Other agents". Read only allows `tabs`,
  `tab_*`, `attach`, `navigate`, `snapshot`, `read`, `wait`, `wait_for_user`, `flow_list`,
  `record_*` and `web_*`, and refuses `act`, `batch`, `flow_run`, `flow_heal` and `flow_save`; a
  read-only standalone run is refused every action but navigating, waiting, scrolling and tab
  switches, checked at each step. Off refuses every tool. The agent gets an error that names the
  setting. This is a convenience control, not a security boundary: the name is self-reported, and
  an agent with a shell can run `druzhe act` (the socket API) as you; the approval rules above
  still apply there.
- **Who can change these.** Approval mode, trusted sites, agent access, the allowlist, upload
  folders and the profile are changed only on the dashboard's Settings (`/api/settings`,
  `/api/profile`, behind its token and exact Host/Origin checks); the extension's gear opens that
  page. The extension itself only receives the approval mode and "Any tab", and can change only
  "Any tab" (its side panel switch). No MCP tool or socket command reads or writes them. Changes
  apply at once, without a restart. The relay shares the 0600 daemon socket, so a program running as
  you could still flip "Any tab", as it could edit `config.toml` itself.
- **Your data.** The dashboard's Settings lists profile keys, shows a value only when
  you press Show (fetched for that one key), and add, edit or delete values in `profile.toml`
  (written 0600; a key's bound sites are kept). Agents only ever see `{{profile.key}}`.
- **Upload folders.** `upload` reads files only from the folders in `guard.upload_dirs` (after
  resolving symlinks). A file elsewhere is refused before you are asked to approve the upload, and a
  missing file is just "not found". With the extension linked, you see "Druzhe may only upload files
  from folders you allow: <folder>" with "Allow this folder" (adds the file's folder, written to
  config.toml and the audit log as `upload_dir_add`, then the upload asks as usual) and "Not now".
  Never offered or accepted: the root, your home folder or a folder holding it, hidden folders in your
  home folder (`~/.ssh`, `~/.aws`, `~/.config`) and anything inside them, and Druzhe's own config,
  data and runtime folders. Only you can add
  a folder, from the extension, the dashboard's notice or Settings → Upload folders; the agent cannot.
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
  network port and no pairing secret. See [docs/adr/0010-native-messaging.md](adr/0010-native-messaging.md).

The full design is in [docs/adr/0006-safety-model.md](adr/0006-safety-model.md) and
[docs/adr/0009-unified-guarded-fail-closed.md](adr/0009-unified-guarded-fail-closed.md).
