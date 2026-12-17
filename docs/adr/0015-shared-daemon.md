# 0015: One shared daemon; every `druzhe mcp` is its client

Date: 2026-12-17 · Status: accepted

## Context
The first `druzhe mcp` claimed the socket and held Chrome in-process. A second agent's session failed
with "only one session at a time", and when the owner exited (a Herdr worker closing) every other
client lost Chrome.

## Decision
- `druzhe daemon` holds Chrome for everyone. Each `druzhe mcp` is a client: it starts a detached daemon
  if none answers, and never shuts one down that another session uses.
- A client opens a `session` on the socket and keeps that connection open. The daemon counts sessions,
  stays up while any is open, and exits on the usual idle timeout after the last one leaves.
- The session carries the confirmations of that session's own actions (by request id `mcp-<tag>-<n>`) to
  its MCP elicitation, and the user's answers back. Only that connection can answer them. The dashboard,
  the popup and the native dialog are still asked as well (ADR 0012).
- The session states the client's version. A daemon of another version shuts down for it only when no
  session and no request uses it. Otherwise every tool says which version runs and how to switch.
- `druzhe ui` next to a daemon with sessions asks it to serve the dashboard (`ui_start`). This replaces
  0012's "`bagent mcp` takes over the socket".

## Consequences
- One agent exiting leaves the others' Chrome link and tabs up.
- Any process that can spawn `druzhe mcp` can answer its elicitations, as before. A session can never
  answer another session's or the CLI's confirmations.
- After an update the daemon restarts on the new version. Old clients are told to reconnect.
