// MV3 service worker: wires chrome.* into the Router and keeps the daemon connection up.
// Runs again on every worker start, so it reconnects whenever Chrome wakes it.

import { Connection, type ConnStatus } from "./connection";
import { Router, type Browser, type Store } from "./router";

export const DEFAULT_PORT = 47321;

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

const store: Store = {
  async getToken() {
    const { token } = await chrome.storage.local.get("token");
    return typeof token === "string" ? token : undefined;
  },
  setToken: (token) => chrome.storage.local.set({ token }),
  clearToken: () => chrome.storage.local.remove("token"),
};

async function getPort(): Promise<number> {
  const { port } = await chrome.storage.local.get("port");
  return typeof port === "number" ? port : DEFAULT_PORT;
}

// Tell an open popup to refresh; no listener when it is closed, which is fine.
function notifyPopup(): void {
  chrome.runtime.sendMessage({ kind: "state_changed" }).catch(() => {});
}

let status: ConnStatus = "closed";
const router = new Router(browser, store, (m) => conn.send(m), chrome.runtime.getManifest().version, notifyPopup);
const conn = new Connection((url, ev) => {
  const ws = new WebSocket(url);
  ws.onopen = () => ev.onOpen();
  ws.onmessage = (m) => ev.onMessage(m.data);
  ws.onclose = () => ev.onClose();
  return ws;
}, {
  hello: () => router.hello(),
  onMessage: (m) => {
    router.handle(m).catch((e) => console.error("relay: handler failed", e));
  },
  onStatus: (s) => {
    status = s;
    notifyPopup();
  },
});

chrome.debugger.onEvent.addListener((source, method, params) => router.onEvent(source, method, params));
chrome.debugger.onDetach.addListener((source, reason) => router.onDetach(source, reason));

export type PopupRequest =
  | { kind: "get_state" }
  | { kind: "attach_tab"; tabId: number }
  | { kind: "detach_tab" }
  | { kind: "set_port"; port: number }
  | { kind: "forget_pairing" }
  | { kind: "confirm_code"; code: string };

export interface PopupState {
  status: ConnStatus;
  port: number;
  paired: boolean;
  pairCode?: string;
  tabId?: number;
  authed?: boolean;
}

async function popupState(): Promise<PopupState> {
  return {
    status,
    port: await getPort(),
    paired: (await store.getToken()) !== undefined,
    ...router.state,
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
    case "set_port":
      await chrome.storage.local.set({ port: req.port });
      conn.connect(relayUrl(req.port));
      break;
    case "confirm_code":
      await router.confirmPairCode(req.code);
      break;
    case "forget_pairing":
      await router.forgetPairing();
      conn.connect(relayUrl(await getPort()));
      break;
  }
  return popupState();
}

chrome.runtime.onMessage.addListener((req: PopupRequest, sender, sendResponse) => {
  if (sender.id !== chrome.runtime.id || !("kind" in req) || (req.kind as string) === "state_changed") return false;
  onPopupRequest(req).then(sendResponse, (e) => sendResponse({ error: String(e) }));
  return true;
});

function relayUrl(port: number): string {
  return `ws://127.0.0.1:${port}/extension`;
}

getPort().then((port) => conn.connect(relayUrl(port)));
