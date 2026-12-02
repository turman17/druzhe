# 0002: Own thin CDP layer behind a transport trait

Date: 2026-12-01 · Status: accepted (superseded in part by 0010: the extension relay transport)

## Context
chromiumoxide releases rarely (last 2026-02) and fails on unknown events. headless_chrome is sync.
agent-browser and fetchira both use their own raw CDP over tokio-tungstenite.
There are two ways to attach to the user's Chrome, with different limits:
- Auto-connect (`DevToolsActivePort`, Chrome 144+) shows an Allow dialog on each connection.
- The `chrome.debugger` extension has no Browser domain and shows an infobar.

## Decision
- `crates/cdp` is a JSON-RPC client over WebSockets.
- Events stay as `serde_json::Value`, with typed params only for the commands we use.
- It uses flat sessions.
- `CdpTransport` has two implementations: direct WebSocket (auto-connect, or Chrome for Testing in tests) and the extension relay.
- One daemon holds the connection.

## Consequences
We maintain about 25 CDP commands ourselves. Supporting the extension path means avoiding the Browser domain everywhere.
