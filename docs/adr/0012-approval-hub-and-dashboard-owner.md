# 0012: One approval hub, and the socket owner serves the dashboard

Date: 2026-12-02 · Status: accepted; the socket take-over is replaced by 0015 (shared daemon)

## Context
Approvals had one consumer at a time: MCP elicitation, else the native dialog, else the dashboard
queue. The popup could not answer at all. `bagent mcp` and `bagent ui` refused to run together, because
only one process may hold the Chrome connection, so a Claude-driven run could not be watched.

## Decision
- A `ConfirmHub` offers every request to every live channel at once: host elicitation, the dashboard,
  the extension popup (`confirm_ask`), the native dialog and the TTY. The first answer wins. The others are
  withdrawn (`confirm_cancel`, `confirmation_resolved`, the dialog process is killed). A timeout denies.
  An answer to an unknown or finished id is ignored. Only user surfaces can answer; no tool or page can.
- The process that owns the daemon socket serves the dashboard. `bagent ui` next to a running MCP session
  asks it to start one (`ui_start`). `bagent mcp` next to a running dashboard takes over the socket and serves
  the dashboard on the same port with the same token, kept in the runtime dir with mode 0600.
- After taking the socket, extension-mode calls wait up to 5 s for the native host to relink.
- A click refused before anything reached the page (`Error::Refused`, a covered element) is not reported
  as "may have run", so the host can clear the overlay and retry.

## Consequences
- Under `bagent ui` the native dialog now also appears next to the dashboard. Answering either one closes the other.
- An answer typed into a TTY cannot be withdrawn, but the TTY is only asked when the dialog cannot be shown.
