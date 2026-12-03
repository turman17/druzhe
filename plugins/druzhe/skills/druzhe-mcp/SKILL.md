---
name: druzhe-mcp
description: Do web tasks in the user's own logged-in Chrome through the Druzhe MCP tools, with irreversible steps held for the user's approval.
---

# Druzhe MCP

Use the tools the host lists: `tabs`, `tab_open`, `navigate`, `snapshot`, `act`, `batch`, `read`, `wait`,
`wait_for_user`, `flow_list`, `flow_run`, `flow_save`, `record_start` and `record_stop`. Load deferred
tool definitions before calling them, and use their exact names and schemas.

Open your own tab with `tab_open` (`read: true` when you only need the text), take a `snapshot`, and act on
its refs. Use `batch` for every run of steps you can predict (fill, fill, click): it returns one diff.

Druzhe holds anything that would send or change data until the user approves it. Never work around a
hold or a denial; report it. On a CAPTCHA or another human check call `wait_for_user` and never solve it.

After a task works, `flow_save` stores it; `flow_run` replays a saved flow with no model calls.
Read `references.md` for refs, locators and flows.
