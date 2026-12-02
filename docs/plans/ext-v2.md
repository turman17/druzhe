# Plan: extension v2   branch: feat/ext-v2

## Context
In the live demo, connecting the extension was the weakest part:
- a 6-digit code typed on one side and confirmed on the other;
- two "connected" states that disagreed with each other;
- silent 30 s timeouts;
- the CLI attaching to `chrome://extensions` instead of the tab the user picked;
- a debug-panel popup with no icon.

The user chose **Chrome Native Messaging**: no codes, no clicks. Chrome launches our helper and
checks both ends itself. They also chose the **Druzhe** brand from the Figma file (Extension
page `5:7`: toolbar icons at 16/32/48/128 in idle, active and needs-approval, and a 360 px popup).
The intended outcome: install bagent, run `bagent setup` once, load the extension, and it
just works. The popup looks like the design, and every failure says what to do.

Prerequisite: commit `fix/required-fields` (the required-fields guard, already verified) and merge
it into `feat/v1`. Then branch `feat/ext-v2` off `feat/v1`.

## Design
- **Transport.** The extension calls `chrome.runtime.connectNative("com.druzhe.bridge")`.
  - Chrome starts the host from a manifest that `bagent setup` writes. The manifest's
    `allowed_origins` holds our fixed extension id, which `"key"` in manifest.json pins.
  - The host is the `bagent` binary itself. Chrome passes the caller origin as argv[1]
    (`chrome-extension://…`), and `main` checks that origin before any clap parsing, then runs
    the bridge.
  - The bridge converts Chrome's 4-byte length-prefixed JSON on stdin/stdout to JSON lines on the
    daemon socket (`Paths::socket()`, mode 0600) through a new `Command::ExtensionLink`. That
    command turns the connection into a long-lived RelayMsg stream.
  - When no daemon, dashboard or MCP session is running, the bridge does **not** spawn one. It
    sends `host_status {daemon:false}` every 2 s until a socket appears, and the popup shows the
    design's "Daemon offline" state with `bagent ui`.
- **Trust.**
  - Chrome verifies the extension id against `allowed_origins`, and only same-user processes can
    open the 0600 socket.
  - The TCP port 47321, Host/Origin checks, pairing codes, HMAC challenge and token file are all
    **deleted**. That removes port squatting and DNS rebinding instead of guarding against them.
  - Record this in ADR 0010, which supersedes the relay parts of ADR 0002 and ADR 0006.
- **Relay core is reused.** In `crates/relay/src/lib.rs`, keep `Inner`/`ConnState`,
  `activate`/`deactivate`/`dispatch`, `request`, `attach`, `list_tabs` and the `CdpTransport`
  impl. Swap the axum WebSocket for a generic framed stream: `ExtRelay::serve(reader, writer)`
  runs the existing `run` loop.
- **Protocol** (`crates/core/src/relay.rs`, mirrored in `extension/src/protocol.ts` and the shared
  fixture `extension/test/fixtures/relay.json`):
  - Drop `Hello.nonce`, `Challenge`, `Auth`, `Pair`, `Paired` and `Secret`.
  - Add `Welcome {mode, dashboard_url?}` (daemon → extension, after hello), which the popup uses
    for its "Open dashboard" link.
  - Add `HostStatus {daemon}` (bridge → extension).
  - Add an `Error {id?, message}` reply, so a failing `list_tabs`/`attach` answers instead of
    going silent.
- **Tab selection fixes.**
  - When the user attaches from the popup, the extension sends `Attached`, and the daemon adopts
    that tab.
  - `attach --extension` without `--tab` prefers that tab, then the active tab, and skips
    `chrome://`, `chrome-extension://`, `devtools://` and the Web Store.

## Tasks (herdr panes, worktrees per group; F first, then A/B/C in parallel, then D)
- [x] **F (S), contract.** RelayMsg changes in core, the protocol.ts mirror and the shared
  `relay.json` fixture, with serde round-trip tests.
  - owns: `crates/core/src/relay.rs`, `extension/src/protocol.ts`, `extension/test/fixtures/relay.json`
  - verify: `cargo test -p bagent-core`, `npm --prefix extension test -- protocol`
- [x] **A (L), Rust.**
  - Stream relay: `serve(reader, writer)`; delete `auth.rs`, the WS/axum/Origin checks, pairing
    and token.
  - `Command::ExtensionLink` in daemon, ui and mcp.
  - Bridge mode in `main.rs`: native framing, a 1 MiB cap toward Chrome, and polling for the daemon.
  - `bagent setup [--browser chrome|chromium|brave|cft] [--uninstall]`: writes the host manifest
    to the per-OS NativeMessagingHosts dirs (macOS and Linux), and prints the next step.
  - Remove the `pair`/`unpair` CLI and the API and dashboard endpoints; `RelaySection` goes.
  - Tab adoption and the `chrome://` skip; status reports `extension: connected|not set up` honestly.
  - owns: `crates/relay/**`, `crates/cli/src/{main,commands,daemon,service,confirm,config,api,ui,mcp,connect}.rs`, `crates/cli/Cargo.toml`
  - verify:
    - relay tests rewritten over `tokio::io::duplex` (attach, list_tabs, cdp round-trip, events, error reply, disconnect);
    - framing tests (length prefix, oversize);
    - `setup` writes the expected JSON into a temp HOME;
    - `scripts/verify.sh`.
- [x] **B (M), extension.**
  - Manifest: name Druzhe, `"key"` (the public key is committed; the private key is not kept),
    `nativeMessaging`, icons.
  - `connection.ts` becomes a `connectNative` port with reconnect backoff. Errors distinguish
    "host not found" (shows *Set up*) from "daemon offline".
  - `router.ts` loses the handshake and the `authed` gate, and sends error replies.
  - Delete `auth.ts`.
  - Toolbar icon state through `chrome.action.setIcon`: idle when connected, active when a tab is attached.
  - Popup rebuilt to the Figma design as a pure `view(state)` plus thin DOM code. States:
    *Set up needed* (`bagent setup` command and copy button), *Connected · idle*, *Attached tab*
    (tab title and origin, Detach), *Daemon offline* (`bagent ui`, Retry).
  - Header: mark, "Druzhe" and a status pill. Footer: "Open dashboard ↗" and the version.
  - Tokens from the Figma variables (light and dark). Literata is a bundled woff2 subset (OFL)
    used only for the wordmark; system-ui and ui-monospace stacks cover the rest.
  - Icons exported from Figma symbols `22:12`…`22:76` to `extension/static/icons/{idle,active,attention}-{16,32,48,128}.png`.
  - owns: `extension/**` except the files F owns
  - verify: `npm --prefix extension test`, covering router without the handshake, a fake-Port connection, and `view()` for each state.
- [x] **C (S), webui and docs.**
  - The Connection page drops the pairing form and shows the extension as connected, not set up
    (with the `bagent setup` command), or offline.
  - README install steps; AGENTS.md map and commands; ADR 0010; CHANGELOG; `docs/api.md` and
    `webui/API.md` routes.
  - owns: `webui/**`, `README.md`, `AGENTS.md`, `CHANGELOG.md`, `docs/adr/0010-*.md`, `docs/api.md`
  - verify: `npm --prefix webui test`, `scripts/verify.sh`
- [x] **D (M), live end-to-end** (lead, after merging A, B and C). A new `scripts/e2e.sh` block uses
  Chrome for Testing with `--load-extension=extension/dist` and the host manifest written into
  `<user-data-dir>/NativeMessagingHosts`. It starts the daemon, then `bagent attach --extension`
  (with no tab given it should pick the fixture tab), then snapshot, click, and stop the daemon
  (the popup state goes offline), then restart (it reconnects with no clicks).

## Out of scope (next round)
- Approving from the popup (the design's *Needs approval* state) and the amber attention icon. The
  daemon would have to push pending confirmations. For now the popup links to the dashboard.
- The rename from `bagent` to `druzhe` (binary, crates, config dirs) and Chrome Web Store publishing.
  The host name `com.druzhe.bridge` and the extension name are already final.
- Windows (it registers native hosts in the registry).

## Verify (overall)
- `scripts/verify.sh` and `scripts/e2e.sh` pass.
- On the user's real Chrome:
  1. Remove the old extension.
  2. Run `bagent setup`.
  3. Load `extension/dist` unpacked.
  4. With `bagent ui` running, the popup shows *Connected* with no code, and "Attach this tab" on
     Wikipedia makes `bagent snapshot` work right away.
  5. Stopping the daemon shows *Daemon offline*, and starting it reconnects automatically.
- Screenshot the popup states next to the Figma frames (`22:114`, `22:159`, `22:194`, `22:301`).
