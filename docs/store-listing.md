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

- Works with the AI you already pay for: run Druzhe as a tool inside Claude, Codex, ChatGPT or
  Gemini, or standalone with your own API keys.
- Asks before anything irreversible. Before a submit, publish, payment or delete, you see what will
  be sent (the site, the method and the fields) and approve or deny it.
- Side panel: follow every step live, stop at any moment, or take over the tab and hand it back.
- Learns as it goes: a finished task is saved as a flow that replays later with no AI calls, on
  demand or on a schedule.
- Local by design: the extension talks only to the Druzhe program on your computer, never to a
  server of ours.

Needs the Druzhe program (`brew install druzhe`, then `druzhe connect`).

## Permissions and why
| Permission | Why |
| --- | --- |
| `debugger` | Read pages and act in the tabs you allow (clicks, typing, snapshots), and hold requests for approval. |
| `tabs` | List, open, focus and close the tabs the agent works in. |
| `tabGroups` | Keep the agent's tabs in one "Druzhe" group so you can see them. |
| `nativeMessaging` | Talk to the Druzhe program on this computer; the only channel the extension uses. |
| `storage` | Remember the "Any tab" switch and which tabs you attached. |
| `notifications` | Tell you when an approval or a human check needs you. |
| `sidePanel` | Show the live run, approvals, Stop and Take over next to the page. |

**Single purpose**: let the user's local Druzhe agent see and act in the browser tabs the user
allows, with the user's approval for irreversible actions.

**Remote code**: none. All code ships in the package.

**Data use disclosures**: handles website content and user activity in allowed tabs, only to
provide the agent's function, passed to the local Druzhe program; not sold, not used for ads or
creditworthiness. Privacy policy: `docs/privacy.md` (publish it at a public URL, e.g. the GitHub
Pages site or the raw file on GitHub).

## Images
- Store icon 128×128: `extension/static/icons/idle-128.png`.
- Screenshots, 1280×800, from the playground Chrome on the offline fixtures (`scripts/e2e.sh` serves them):
  1. Side panel during a run on `fixtures/sites/editor`: steps, current caption, Stop.
  2. Approval in the side panel with "Will send" (title and tags of the story).
  3. The page with the companion dock, cursor trail and spotlight ring.
  4. Recap card with "Saved as flow" next to the dashboard flows library.
  5. Popup: status and "Open side panel".
- Small promo tile 440×280: the teal mark and "Druzhe: your browser agent, your approval".

## Publishing steps (owner)
1. Register at the Chrome Web Store developer dashboard (one-time fee) with the owner's account.
2. New item → upload the zip from `pack.sh`.
3. Fill the fields above, upload the images, set the privacy policy URL, answer the data use form.
4. Submit for review. Once it has an id, set `DRUZHE_STORE_EXTENSION_ID=<store id>` when building
   release binaries (read at build time), or when running `druzhe connect`/`druzhe setup` (read at
   run time). Setup then lists `chrome-extension://<store id>/` in the native host manifest's
   `allowed_origins` next to the unpacked id, and the wrapper passes the id on to the bridge, so
   both builds can reach it. Then pin it as the default in `crates/cli/src/setup.rs`.
