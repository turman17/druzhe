// MV3 service worker: wires chrome.* into the Router and keeps the native port to the bridge up.
// Runs again on every worker start, so it reconnects whenever Chrome wakes it.

import { Connection, type ConnStatus } from "./connection";
import { Router, errorMessage, type Browser } from "./router";
import type { PopupState } from "./view";

const browser: Browser = {
  async queryTabs() {
    const tabs = await chrome.tabs.query({});
    return tabs
      .filter((t) => t.id !== undefined)
      .map((t) => ({ id: t.id!, url: t.url ?? "", title: t.title ?? "", active: t.active }));
  },
  attach: (tabId) => chrome.debugger.attach({ tabId }, "1.3"),
  detach: (tabId) => chrome.debugger.detach({ tabId }),
  sendCommand: (target, method, params) =>
    chrome.debugger.sendCommand(target, method, (params ?? undefined) as { [key: string]: unknown } | undefined),
};

const SIZES = [16, 32, 48, 128] as const;

function iconPaths(name: "idle" | "active"): Record<number, string> {
  return Object.fromEntries(SIZES.map((s) => [s, `icons/${name}-${s}.png`]));
}

let iconTabId: number | undefined;

/** Tells an open popup to refresh (no listener when it is closed, which is fine) and syncs the toolbar icon. */
function changed(): void {
  chrome.runtime.sendMessage({ kind: "state_changed" }).catch(() => {});
  const { tabId } = router.state;
  if (tabId === iconTabId) return;
  iconTabId = tabId;
  chrome.action.setIcon({ path: iconPaths(tabId === undefined ? "idle" : "active") }).catch(() => {});
}

let welcome: { mode?: string; dashboardUrl?: string } = {};
let lastSeen: number | undefined;

const router = new Router(browser, (m) => conn.send(m), chrome.runtime.getManifest().version, changed);
const conn = new Connection(
  (host) => chrome.runtime.connectNative(host),
  () => chrome.runtime.lastError?.message,
  {
    hello: () => router.hello(),
    onMessage: (m) => {
      if (m.type === "welcome") {
        welcome = { mode: m.mode, ...(m.dashboard_url !== undefined && { dashboardUrl: m.dashboard_url }) };
        // A restarted daemon does not know the tab we kept attached; let it adopt it again.
        if (router.state.tabId !== undefined) conn.send({ type: "attached", tab_id: router.state.tabId });
        changed();
        return;
      }
      router.handle(m).catch((e) => console.error("relay: handler failed", e));
    },
    onStatus: (s: ConnStatus) => {
      if (s !== "connected") {
        if (welcome.mode !== undefined) lastSeen = Date.now();
        welcome = {};
      }
      changed();
    },
  },
);

chrome.debugger.onEvent.addListener((source, method, params) => router.onEvent(source, method, params));
chrome.debugger.onDetach.addListener((source, reason) => router.onDetach(source, reason));

export type PopupRequest = { kind: "get_state" } | { kind: "attach_tab"; tabId: number } | { kind: "detach_tab" } | { kind: "retry" };

async function popupState(): Promise<PopupState> {
  const { tabId } = router.state;
  let tab: PopupState["tab"];
  if (tabId !== undefined) {
    const t = await chrome.tabs.get(tabId).catch(() => undefined);
    tab = { id: tabId, title: t?.title ?? "", url: t?.url ?? "" };
  }
  return {
    status: conn.status,
    version: chrome.runtime.getManifest().version,
    ...welcome,
    ...(tab !== undefined && { tab }),
    ...(lastSeen !== undefined && { lastSeen }),
  };
}

async function onPopupRequest(req: PopupRequest): Promise<PopupState> {
  switch (req.kind) {
    case "attach_tab":
      await router.attachTab(req.tabId);
      break;
    case "detach_tab":
      await router.detachTab("popup");
      break;
    case "retry":
      conn.connect();
      break;
  }
  return popupState();
}

chrome.runtime.onMessage.addListener((req: PopupRequest, sender, sendResponse) => {
  if (sender.id !== chrome.runtime.id || !("kind" in req) || (req.kind as string) === "state_changed") return false;
  onPopupRequest(req).then(sendResponse, (e) => sendResponse({ error: errorMessage(e) }));
  return true;
});

conn.connect();
