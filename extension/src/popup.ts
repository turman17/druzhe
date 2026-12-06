// Thin DOM layer: asks the service worker for state, renders view(state), forwards clicks. The
// popup shows status, approvals and checks; everything else lives in the side panel.

import { $, Focus, Requests, approvalKeys, el, header, row, settingsButton, updateNotice } from "./dom";
import { updateLine, view, type PopupState } from "./view";

const focus = new Focus();
const requests = new Requests(render);

/** Opens the side panel in this window; needs the click's user gesture, so it runs here. */
async function openPanel(): Promise<void> {
  try {
    const win = await chrome.windows.getCurrent();
    await chrome.sidePanel.open({ windowId: win.id! });
    window.close();
  } catch (e) {
    requests.error = e instanceof Error ? e.message : String(e);
    void requests.send({ kind: "get_state" });
  }
}

function render(s: PopupState): void {
  const m = view(s);
  header(m);
  const b = m.body;
  const nodes =
    b.kind === "connected"
      ? [
          el("dl", {}, ...b.rows.map(([k, v]) => row(k, v))),
          ...(b.caption !== undefined ? [el("p", { className: "caption" }, b.caption)] : []),
          el("button", { className: "primary", id: "open-panel", onclick: () => void openPanel() }, "Open side panel"),
        ]
      : requests.alert(b);
  focus.replace($("body"), [...nodes, ...updateNotice(updateLine(s.update), requests), requests.errorLine()], b.kind === "approval" ? b.id : undefined);
}

approvalKeys();
settingsButton(requests);
void requests.send({ kind: "get_state" });
