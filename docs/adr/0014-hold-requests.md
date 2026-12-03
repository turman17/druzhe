# 0014: Ask when a click sends data, not before it

Date: 2026-12-02 · Status: accepted

Refines [0013](0013-learned-approvals.md): for an element seen for the first time, the classifier no
longer asks before the click.

## Context
The classifier asked before any first-time click on a button named like "Publish". On the fixture
editor (and on Medium-like sites) the first "Publish" only opens a preview, so the question came
before the topics were added: in the bench matrix every host stopped there. Learning fixes it only
for the second visit.

## Decision
- A click on an element memory knows nothing about (`Rule::Unknown`) that the classifier flags goes
  through `Browser::act_holding` with a `Hold`. The click runs at once.
- `CdpBrowser` turns on `Fetch` interception (request stage) on the page and its iframe sessions for
  that act only. GET, HEAD, OPTIONS and pings continue at once. The first other request waits: the
  guard asks the user with the usual prompt (the live element's summary, "first time" text), the
  reason naming the request ("this click sends POST to example.com"). On approve, it and the act's
  later requests continue. On deny, or if asking fails, they fail with `BlockedByClient`, and the act
  returns `Denied` ("the click ran, nothing was sent"). The act waits for the answer before it
  settles. A request paused after the act fails unasked. Interception goes off after the act, also
  when the act's future is dropped (held requests fail first).
- The guard writes its `attempt` audit line through `Hold::starting`, once the browser is holding,
  so the ask-first fallback leaves no extra line.
- Form submit buttons are held like any click when the result stays in this tab: a GET filter or
  search form runs, a POST (native or from script) is held. A submit whose form or button
  `target` opens another tab (`Element.new_tab`) is asked first, since that tab is out of reach.
  A GET submit carries form values in the URL to the same site; that is treated as reading.
- Key presses (Enter, Space) and typed newlines are held the same way (amended 2026-12-03: the
  bench matrix stopped every host at Enter in the editor's topic box, which only adds a chip).
  They are judged on the focused element (the typed-into one for Type); its form's `target`, or
  its default button's `formtarget`, sets `new_tab` for a field too. The prompt says "this key
  press sends POST to …".
- Still asked first: key presses with unknown focus, new-tab submits (by click or key), pages controlled by a service worker, browsers that can't
  intercept (`act_holding` returns `None`: nothing ran), the user's "always ask", learned `commits`
  and replay approvals, which behave as before.
- A held click that sent nothing is learned as `ui_only` by 0013's effects memory. An approved one
  is learned as `commits`, so it is asked first next time.
- The prompt previews what the request sends (`ConfirmRequest.sending`: method, URL, fields;
  password/token-like fields `(hidden)`, long values shortened). Profile values in it are masked
  as `{{profile.key}}`, which is what MCP elicitation, the audit log, tracing and anything
  returned to the host get (amended 2026-12-03). The user approving needs the real values, so
  the guard also fills `ConfirmRequest.revealed`, built from the same request with only keys
  bound to other sites masked (`Vault::reveal`: a key with `origins` shows only when bound to
  the request's origin). It is never serialized and its `Debug` is redacted; the extension
  popup, the dashboard, the native dialog and the terminal read it through
  `ConfirmRequest::shown`. Carrying it beside the masked copy, rather than resolving
  placeholders in each channel, keeps the vault in the guard and cannot un-mask a placeholder
  cut by shortening.
- Extension relay: the extension passes any CDP method, so `Fetch` works through `chrome.debugger`.

## Consequences
- The user is asked once, at the moment data would leave, and the question says where it goes.
- Requests not seen as paused (a lagged event stream, a dedicated worker's own fetch, a
  `window.open` into another tab) are not held. A lagged pause is failed at the end of the act,
  not sent. Other sends are out of reach of the page's interception, as today's effects
  observation is.
- A page's own background POST during the act (analytics over `fetch`) triggers the question too:
  safe, but it names that request.
