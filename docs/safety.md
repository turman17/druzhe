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
