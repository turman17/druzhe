# Chrome Web Store listing

Everything to submit the extension. Publishing needs the owner's developer account; the steps
are at the end.

## Package
`extension/scripts/pack.sh` → `extension/pack/druzhe-<version>.zip` (runs tests and the build,
leaves out the manifest `key`, which the store does not accept).

## Store fields
- **Name**: Druzhe
- **Summary** (≤132 chars): Your browser agent in your own Chrome: Claude, Codex or Gemini does the clicking, and you approve anything that sends.
- **Category**: Productivity → Tools
- **Language**: English

**Description**

Druzhe lets an AI agent do real tasks in the Chrome you already use, with your logins, while you
watch and stay in charge.

- Works with the AI you already pay for: Druzhe is a tool inside Claude Code, Codex, Gemini CLI,
  Antigravity and other MCP apps, or runs standalone with your own API keys.
- Nothing leaves without your yes. When a click would send data (a payment, a post, a form), the
  request is held and you see exactly what would go out: the site, the method and every field with
  your real values. Approve or deny it.
- Side panel: follow every step live, stop at any moment, or take over the tab and hand it back.
- Learns as it goes: a finished task is saved as a flow that replays later with no AI calls, on
  demand or on a schedule.
- Local by design: the extension talks only to the Druzhe program on your computer, never to a
  server of ours.

After install, a setup page checks for the Druzhe program and shows the install command for your
system if it's missing; it turns green by itself once Druzhe is linked.

Install the free Druzhe program: https://turman17.github.io/Druzhe-website/docs/install/
Open source (Apache-2.0): https://github.com/turman17/druzhe

## Permissions and why
| Permission | Why |
| --- | --- |
| `debugger` | Read pages and act in the tabs you allow (clicks, typing, snapshots), and hold requests for approval. |
| `tabs` | List, open, focus and close the tabs the agent works in. |
| `tabGroups` | Keep the agent's tabs in one "Druzhe" group so you can see them. |
| `nativeMessaging` | Talk to the Druzhe program on this computer; the only channel the extension uses. |
| `storage` | Remember the last "Any tab" setting and which tabs you attached. |
| `notifications` | Tell you when an approval or a human check needs you. |
| `sidePanel` | Show the live run, approvals, Stop and Take over next to the page. |

The extension has no options page: its gear opens Druzhe's Settings on the local dashboard
(`127.0.0.1`), which the Druzhe program serves; the settings live there, not in Chrome.

**Single purpose**: let the user's local Druzhe agent see and act in the browser tabs the user
allows, with the user's approval for irreversible actions.

**Remote code**: none. All code ships in the package.

**Data use disclosures**: handles website content and user activity in allowed tabs, only to
provide the agent's function, passed to the local Druzhe program; not sold, not used for ads or
creditworthiness. Privacy policy: https://turman17.github.io/Druzhe-website/privacy/

## Images
All in `extension/store/`, cut from a real run on the offline Larchwick demo site:
- Store icon 128×128: `extension/static/icons/idle-128.png`.
- Small promo tile 440×280: `promo-small.png`.
- Screenshots 1280×800:
  1. `1-agent.png`: Druzhe at work on the results page (cursor, ring, dock).
  2. `2-approval.png`: "Confirm and pay" held next to the side panel's "Will send".
  3. `3-connected.png`: the dashboard after install, "Connected to your agents".
  4. `4-booked.png`: the booking confirmed after you approve.
  5. `5-welcome-missing.png`: the setup page when the Druzhe program isn't installed yet.

## Publishing steps (owner)
1. Register at the Chrome Web Store developer dashboard (one-time fee) with the owner's account.
2. New item → upload the zip from `pack.sh`.
3. Fill the fields above, upload the images, set the privacy policy URL, answer the data use form.
4. Submit for review. Once it has an id, set `DRUZHE_STORE_EXTENSION_ID=<store id>` when building
   release binaries (read at build time), or when running `druzhe connect`/`druzhe setup` (read at
   run time). Setup then lists `chrome-extension://<store id>/` in the native host manifest's
   `allowed_origins` next to the unpacked id, and the wrapper passes the id on to the bridge, so
   both builds can reach it. Then pin it as the default in `crates/cli/src/setup.rs`.

## Status
Published (public) on 2026-12-07: https://chromewebstore.google.com/detail/druzhe/oemdeijodppippofjpfebpjdbomgocln
(item `oemdeijodppippofjpfebpjdbomgocln`, pinned as `STORE_ID` in `crates/cli/src/setup.rs`). The listing
runs 0.1.0; upload `extension/pack/druzhe-<version>.zip` (`extension/scripts/pack.sh`) for each
release. Screenshots 1-4 are the `.jpg` copies (the store rejects PNGs with alpha). Chrome does not
let any extension script the Web Store pages, so the listing is edited by hand.
