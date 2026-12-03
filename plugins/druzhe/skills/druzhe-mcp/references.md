# Druzhe references

- Refs (`e3`) come from `snapshot` and stay valid across small page changes. Prefer a ref over CSS.
- `act` takes one action on a ref, a CSS selector or a locator and returns the page diff.
- `wait` accepts ms, load, idle, text or URL; prefer text or URL.
- A step refused by the guard comes back as a hold or a denial. Tell the user what is waiting for approval.
- `flow_run` replays a saved flow; a broken step returns `needs_heal`, and `flow_heal` replaces it.
- `record_start` records the attached tab to a GIF (max 90 s) until `record_stop`.
- Setup and Chrome extension: `druzhe connect`.
