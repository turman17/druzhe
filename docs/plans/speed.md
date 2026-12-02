# Plan: speed on real sites   branch: feat/speed

## Context
A real run ("latest HackerNoon post about Rust") took 3m18s; ~25s was the model. The rest:
the extension link went silent (no pong for 14 min) while the daemon still treated it as up, so
every request waited a 30 s timeout; `wait idle` always times out on real sites (15 s); a click
waited up to 30 s for the full `load` event; the dashboard shows 0ms for host steps.

## Tasks
- [x] S1 Link liveness: the relay pings every 5 s; no message from the extension for 15 s marks the link
  dead (drop it, fail pending requests at once with "the Druzhe extension stopped responding; it
  reconnects by itself, or reload it in chrome://extensions"). The bridge then sees the stream close
  and relinks (host_status false -> true -> hello). Extension requests (list_tabs, attach, open_tab,
  close_tab) time out after 10 s, CDP commands after 15 s (Runtime.evaluate included), not 30.
- [x] S2 `wait idle` on real sites: ignore WebSocket, EventSource, long-poll (requests open > 2 s),
  Ping/beacon and third-party analytics; quiet = 500 ms; cap at 3 s and return ok with a note
  ("network still busy; continued") instead of an error. Tool description says prefer `load`/`text`.
- [x] S3 Settle after an act: wait for the new document's DOMContentLoaded (or `interactive`
  readyState), capped at 5 s, then continue (not an error); keep the full load only for explicit
  `wait load`. Prerendered activations (no new load event) must not wait: fixtures/sites/prerender.
- [x] S4 Dashboard timings for host steps: duration from the audit attempt line to its outcome line,
  and for non-audited tools (snapshot, read, tab_*) record a timing line too so Steps show real ms.
## Verify
- unit tests for each; live #[ignore] tests: prerender click < 2 s, a page with a never-ending
  fetch loop: wait idle returns in ≤ 3.5 s ok; a dead fake extension (stops answering pings) is
  dropped within 15 s and a request fails in < 1 s after that.
- scripts/verify.sh green.
