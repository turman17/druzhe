# 0010: Native messaging for the extension relay

Date: 2026-12-02 · Status: accepted

Supersedes the relay parts of [0002](0002-cdp-layer-and-transports.md) and [0006](0006-safety-model.md).

## Context
The extension relay ran on a loopback TCP port (47321) and needed pairing: a code the user confirmed,
an HMAC challenge, and a stored token. Host and Origin checks stopped web pages but not other local
processes, so the token was the real secret. Pairing was friction, and any local process could probe the port.

## Decision
- The extension calls `chrome.runtime.connectNative("com.druzhe.bridge")`. Chrome starts `bagent` from a
  manifest that `bagent setup` writes, through a small wrapper script that keeps the config, data and runtime dirs.
- The bridge pipes Chrome's length-prefixed JSON to the daemon's Unix socket and back. Chrome's stdout
  is the protocol, so logs go elsewhere.
- The daemon answers `hello` with `welcome{mode, dashboard_url?}`; `host_status` tells the extension
  whether the daemon is up.

## Trust model
- Chrome starts the host only for origins in the manifest's `allowed_origins`, which holds the one extension id.
  The id is fixed by the `key` in `manifest.json`.
- The daemon socket is mode 0600 in a per-user dir, so only the same user's processes reach it.
- No network port is open, so a web page cannot reach the relay at all.

## Deleted
TCP port 47321, Host/Origin checks, pairing codes, the HMAC challenge, the token file, `bagent pair`
and `unpair`, and the pair/unpair API routes.

## Consequences
- One setup step (`bagent setup`) replaces pairing. A moved binary needs `bagent setup` again.
- Another process running as the same user can still use the socket; that matches the existing socket API.
