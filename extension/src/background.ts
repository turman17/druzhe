// MV3 service worker: wires chrome.* into the Router and keeps the native port to the bridge up.
// Runs again on every worker start, so it reconnects whenever Chrome wakes it.

import { Connection, type ConnStatus } from "./connection";
import { GROUP_TITLE, Router, errorMessage, type Browser, type Owner, type RouterState } from "./router";
import type { PopupState, UsableTab } from "./view";

const browser: Browser = {
  async queryTabs() {
    const [tabs, groups] = await Promise.all([chrome.tabs.query({}), chrome.tabGroups.query({ title: GROUP_TITLE })]);
    const ours = new Set(groups.map((g) => g.id));
    return tabs
      .filter((t) => t.id !== undefined)
      .map((t) => ({ id: t.id!, url: t.url ?? "", title: t.title ?? "", active: t.active, group: ours.has(t.groupId) }));
  },
  attach: (tabId) => chrome.debugger.attach({ tabId }, "1.3"),
  detach: (tabId) => chrome.debugger.detach({ tabId }),
  sendCommand: (target, method, params) =>
    chrome.debugger.sendCommand(target, method, (params ?? undefined) as { [key: string]: unknown } | undefined),
  async createTab(url, active) {
    const t = await chrome.tabs.create({ url, active });
    return { id: t.id!, windowId: t.windowId };
  },
  closeTab: (tabId) => chrome.tabs.remove(tabId),
  async activateTab(tabId) {
    const t = await chrome.tabs.update(tabId, { active: true });
    if (t?.windowId !== undefined) await chrome.windows.update(t.windowId, { focused: true });
  },
  queryGroups: (windowId) => chrome.tabGroups.query({ windowId }),
  groupTab: (tabId, groupId) => chrome.tabs.group({ tabIds: tabId, ...(groupId !== undefined && { groupId }) }),
  async styleGroup(groupId, title, color) {
    await chrome.tabGroups.update(groupId, { title, color });
  },
};

const ANY_TAB = "any_tab";
// Grants outlive a worker restart for the browser session, not across restarts of Chrome.
const OWNERS = "owners";

const SIZES = [16, 32, 48, 128] as const;

function iconPaths(name: "idle" | "active"): Record<number, string> {
  return Object.fromEntries(SIZES.map((s) => [s, `icons/${name}-${s}.png`]));
}

let iconActive = false;
let savedOwners: RouterState["owners"] | undefined;

/** Tells an open popup to refresh (no listener when it is closed, which is fine), syncs the toolbar icon and saves grants. */
function changed(): void {
  chrome.runtime.sendMessage({ kind: "state_changed" }).catch(() => {});
  const { attached, owners } = router.state;
  if (owners !== savedOwners) {
    savedOwners = owners;
    chrome.storage.session.set({ [OWNERS]: [...owners] }).catch(() => {});
  }
  const active = attached.length > 0;
  if (active === iconActive) return;
  iconActive = active;
  chrome.action.setIcon({ path: iconPaths(active ? "active" : "idle") }).catch(() => {});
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
        conn.send(router.policy());
        // A restarted daemon does not know the tabs we kept attached; let it adopt them again, last one last.
        for (const tabId of router.state.attached) conn.send({ type: "attached", tab_id: tabId });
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
chrome.tabs.onRemoved.addListener((tabId) => router.onTabRemoved(tabId));
chrome.storage.onChanged.addListener((changes, area) => {
  if (area === "local" && ANY_TAB in changes) void router.setAnyTab(changes[ANY_TAB].newValue === true);
});

export type PopupRequest =
  | { kind: "get_state" }
  | { kind: "attach_tab"; tabId: number }
  | { kind: "remove_tab"; tabId: number }
  | { kind: "set_any_tab"; value: boolean }
  | { kind: "retry" };

async function popupState(): Promise<PopupState> {
  const tabs: UsableTab[] = await Promise.all(
    [...router.state.owners].map(async ([id, owner]) => {
      const t = await chrome.tabs.get(id).catch(() => undefined);
      return { id, owner, title: t?.title ?? "", url: t?.url ?? "" };
    }),
  );
  return {
    status: conn.status,
    version: chrome.runtime.getManifest().version,
    ...welcome,
    ...(conn.reason !== undefined && { reason: conn.reason }),
    tabs,
    attached: router.state.attached.length,
    anyTab: router.state.anyTab,
    ...(lastSeen !== undefined && { lastSeen }),
  };
}

async function onPopupRequest(req: PopupRequest): Promise<PopupState> {
  switch (req.kind) {
    case "attach_tab":
      await router.attachTab(req.tabId, "user");
      break;
    case "remove_tab":
      await router.removeTab(req.tabId);
      break;
    case "set_any_tab":
      // storage.onChanged applies it as well; applying it here too lets this reply show it.
      await chrome.storage.local.set({ [ANY_TAB]: req.value });
      await router.setAnyTab(req.value);
      break;
    case "retry":
      async function restore(): Promise<void> {
  const [local, session] = await Promise.all([
    chrome.storage.local.get(ANY_TAB).catch(() => ({}) as Record<string, unknown>),
    chrome.storage.session.get(OWNERS).catch(() => ({}) as Record<string, unknown>),
  ]);
  const owners = session[OWNERS];
  if (Array.isArray(owners)) {
    for (const [id, owner] of owners as [number, Owner][]) router.state.owners.set(id, owner);
  }
  router.state.anyTab = local[ANY_TAB] === true;
}

// Restore first, so the first policy after welcome is the stored one.
void restore().finally(() => conn.connect());
      break;
  }
  return popupState();
}

chrome.runtime.onMessage.addListener((req: PopupRequest, sender, sendResponse) => {
  if (sender.id !== chrome.runtime.id || !("kind" in req) || (req.kind as string) === "state_changed") return false;
  onPopupRequest(req).then(sendResponse, (e) => sendResponse({ error: errorMessage(e) }));
  return true;
});

async function restore(): Promise<void> {
  const [local, session] = await Promise.all([
    chrome.storage.local.get(ANY_TAB).catch(() => ({}) as Record<string, unknown>),
    chrome.storage.session.get(OWNERS).catch(() => ({}) as Record<string, unknown>),
  ]);
  const owners = session[OWNERS];
  if (Array.isArray(owners)) {
    for (const [id, owner] of owners as [number, Owner][]) router.state.owners.set(id, owner);
  }
  router.state.anyTab = local[ANY_TAB] === true;
}

// Restore first, so the first policy after welcome is the stored one.
void restore().finally(() => conn.connect());
