// MV3 service worker: wires chrome.* into the Router and keeps the native port to the bridge up.
// Runs again on every worker start, so it reconnects whenever Chrome wakes it.

import { Approvals, indicator, type IconName, type Remember } from "./approvals";
import { Attentions, notificationText } from "./attention";
import { Connection, type ConnStatus } from "./connection";
import { GROUP_TITLE, Router, errorMessage, type Browser, type Owner, type RouterState } from "./router";
import { approvalsOff, parsePermissions, type Permissions } from "./permissions";
import { Runs } from "./runs";
import type { DaemonStatus, PopupState, UsableTab } from "./view";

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

function iconPaths(name: IconName): Record<number, string> {
  return Object.fromEntries(SIZES.map((s) => [s, `icons/${name}-${s}.png`]));
}

const NOTIFICATION = "approval";
const ATTENTION = "attention-";
// Amber "needs you" from design/tokens.css, under the amber attention icon.
chrome.action.setBadgeBackgroundColor({ color: "#D97706" }).catch(() => {});

let icon: IconName = "idle";
let badge = "";
let savedOwners: RouterState["owners"] | undefined;

/** Tells an open popup or side panel to refresh (no listener when it is closed, which is fine), syncs the toolbar icon and badge and saves grants. */
function changed(): void {
  chrome.runtime.sendMessage({ kind: "state_changed" }).catch(() => {});
  const { attached, owners } = router.state;
  if (owners !== savedOwners) {
    savedOwners = owners;
    chrome.storage.session.set({ [OWNERS]: [...owners] }).catch(() => {});
  }
  const off = lastOff;
  const next = indicator(approvals.list.length, attached.length, attentions.list.length, off);
  if (next.badge !== badge) {
    badge = next.badge;
    chrome.action.setBadgeText({ text: badge }).catch(() => {});
    chrome.action.setTitle({ title: off ? "Druzhe: approvals off" : "Druzhe" }).catch(() => {});
    if (badge === "") chrome.notifications.clear(NOTIFICATION).catch(() => {});
  }
  if (next.icon === icon) return;
  icon = next.icon;
  chrome.action.setIcon({ path: iconPaths(icon) }).catch(() => {});
}

/** Brings the approval in front of the user: an open popup or side panel already shows it, else
 *  the popup if Chrome lets us open it, else a notification that opens it. */
async function showApproval(summary: string, origin: string): Promise<void> {
  const open = await chrome.runtime
    .getContexts({ contextTypes: [chrome.runtime.ContextType.POPUP, chrome.runtime.ContextType.SIDE_PANEL] })
    .catch(() => []);
  if (open.length > 0) return;
  try {
    await chrome.action.openPopup();
  } catch {
    // No focused window, or this Chrome refuses openPopup without a gesture.
    await chrome.notifications
      .create(NOTIFICATION, {
        type: "basic",
        iconUrl: "icons/attention-128.png",
        title: "Druzhe needs your approval",
        message: summary,
        contextMessage: origin,
        requireInteraction: true,
      })
      .catch(() => {});
  }
}

async function focusTab(tabId: number): Promise<void> {
  const t = await chrome.tabs.update(tabId, { active: true }).catch(() => undefined);
  if (t?.windowId !== undefined) await chrome.windows.update(t.windowId, { focused: true }).catch(() => {});
}

chrome.notifications.onClicked.addListener(async (id) => {
  if (id.startsWith(ATTENTION)) {
    chrome.notifications.clear(id).catch(() => {});
    const tabId = attentions.list.find((a) => a.id === Number(id.slice(ATTENTION.length)))?.tabId;
    if (tabId != null) await focusTab(tabId);
    return;
  }
  if (id !== NOTIFICATION) return;
  chrome.notifications.clear(id).catch(() => {});
  const win = await chrome.windows.getLastFocused().catch(() => undefined);
  if (win?.id !== undefined) await chrome.windows.update(win.id, { focused: true }).catch(() => {});
  await chrome.action.openPopup().catch(() => {});
});

/** Chrome's "Allow access to file URLs" for Druzhe, which uploads need; undefined until read. */
let fileAccess: boolean | undefined;

/** Reads file access and tells the daemon when it changed. Turning it on reloads the extension, but
 *  it is checked again while a file_access notice is open in case this Chrome does not. */
async function checkFileAccess(): Promise<void> {
  const now = await chrome.extension.isAllowedFileSchemeAccess().catch(() => undefined);
  if (now === undefined || now === fileAccess) return;
  fileAccess = now;
  if (conn.status === "connected") conn.send({ type: "file_access", allowed: now });
}
setInterval(() => {
  if (attentions.list.some((a) => a.kind === "file_access")) void checkFileAccess();
}, 2000);

let welcome: { mode?: string; dashboardUrl?: string } = {};
/** The daemon's Permissions settings, once it sent them, and why the last change failed. */
let permissions: Permissions | undefined;
/** Approvals were off when the daemon last said; kept across an unlink and a worker restart, so
 *  the OFF badge and banner never vanish while the daemon is away. */
let lastOff = false;
const APPROVALS_OFF = "approvals_off";
let permissionsError: string | undefined;
/** Options pages waiting for a profile value they asked to show, by key. */
const shows = new Map<string, ((value: string | undefined) => void)[]>();
const SHOW_TIMEOUT_MS = 5000;
/** The daemon's answer to `status_ask`; an older daemon never sends one. */
let daemon: DaemonStatus | undefined;
let lastSeen: number | undefined;

const attentions = new Attentions(changed);
const approvals = new Approvals((m) => conn.send(m), changed);
const runs = new Runs((m) => conn.send(m), changed);
const router = new Router(browser, (m) => conn.send(m), chrome.runtime.getManifest().version, changed);
const conn = new Connection(
  (host) => chrome.runtime.connectNative(host),
  () => chrome.runtime.lastError?.message,
  {
    hello: () => router.hello(fileAccess),
    onMessage: (m) => {
      if (m.type === "welcome") {
        welcome = { mode: m.mode, ...(m.dashboard_url !== undefined && { dashboardUrl: m.dashboard_url }) };
        conn.send(router.policy());
        if (fileAccess !== undefined) conn.send({ type: "file_access", allowed: fileAccess });
        conn.send({ type: "status_ask" });
        conn.send({ type: "settings_get" });
        // A restarted daemon does not know the tabs we kept attached; let it adopt them again, last one last.
        for (const tabId of router.state.attached) conn.send({ type: "attached", tab_id: tabId });
        runs.resend();
        changed();
        return;
      }
      if (m.type === "status") {
        daemon = { version: m.version, agents: m.agents };
        changed();
        return;
      }
      if (m.type === "settings") {
        permissions = parsePermissions(m.settings);
        permissionsError = m.error;
        if (lastOff !== approvalsOff(permissions)) {
          lastOff = approvalsOff(permissions);
          chrome.storage.session.set({ [APPROVALS_OFF]: lastOff }).catch(() => {});
        }
        // A refused Show answers with settings: release whoever waits.
        if (m.error !== undefined) for (const key of [...shows.keys()]) answerShow(key, undefined);
        changed();
        return;
      }
      if (m.type === "profile_value") {
        answerShow(m.key, m.value);
        return;
      }
      if (m.type === "confirm_ask") {
        approvals.ask(m);
        // The daemon denies at expires_at and sends a cancel; this covers a lost cancel.
        setTimeout(() => approvals.cancel(m.id), Math.max(0, m.expires_at - Date.now()));
        void showApproval(m.summary, m.origin);
        return;
      }
      if (m.type === "attention") {
        for (const id of attentions.raise(m)) chrome.notifications.clear(ATTENTION + id).catch(() => {});
        chrome.notifications
          .create(ATTENTION + m.id, {
            type: "basic",
            iconUrl: "icons/attention-128.png",
            title: "Druzhe needs you",
            message: notificationText(m),
            requireInteraction: true,
          })
          .catch(() => {});
        return;
      }
      if (m.type === "attention_clear") {
        attentions.clear(m.id);
        chrome.notifications.clear(ATTENTION + m.id).catch(() => {});
        return;
      }
      if (m.type === "run_step") {
        runs.step(m);
        return;
      }
      if (m.type === "run_recap") {
        runs.finish(m);
        return;
      }
      if (m.type === "confirm_cancel") {
        approvals.cancel(m.id);
        return;
      }
      router.handle(m).catch((e) => console.error("relay: handler failed", e));
    },
    onStatus: (s: ConnStatus) => {
      if (s !== "connected") {
        if (welcome.mode !== undefined) lastSeen = Date.now();
        welcome = {};
        daemon = undefined;
        permissions = undefined;
        permissionsError = undefined;
        approvals.clear();
        for (const a of attentions.list) chrome.notifications.clear(ATTENTION + a.id).catch(() => {});
        attentions.clearAll();
        runs.disconnected();
      }
      changed();
    },
  },
);

chrome.debugger.onEvent.addListener((source, method, params) => router.onEvent(source, method, params));
chrome.debugger.onDetach.addListener((source, reason) => router.onDetach(source, reason));
chrome.tabs.onRemoved.addListener((tabId) => {
  router.onTabRemoved(tabId);
  runs.tabRemoved(tabId);
});
chrome.storage.onChanged.addListener((changes, area) => {
  if (area === "local" && ANY_TAB in changes) void router.setAnyTab(changes[ANY_TAB].newValue === true);
});

export type PopupRequest =
  | { kind: "get_state" }
  | { kind: "attach_tab"; tabId: number }
  | { kind: "remove_tab"; tabId: number }
  | { kind: "set_any_tab"; value: boolean }
  | { kind: "answer"; id: number; approve: boolean; remember?: Remember }
  | { kind: "go_to_tab"; tabId: number }
  | { kind: "stop" }
  | { kind: "takeover"; tabId: number; on: boolean }
  /** A file_access notice's fix: Druzhe's own page in chrome://extensions. */
  | { kind: "open_extension_settings" }
  /** A notice's fix button the daemon acts on: "Done, continue", "Allow this site". */
  | { kind: "fix_attention"; id: number }
  /** "Not now" on a notice: the daemon fails the waiting action as declined. */
  | { kind: "decline_attention"; id: number }
  | { kind: "retry" }
  /** The welcome page, while it waits for setup: try the bridge now instead of after the backoff. */
  | { kind: "nudge" }
  /** The welcome page, when it opens: ask the daemon for its version and agents again. */
  | { kind: "status_ask" }
  /** The gear in the popup and side panel, and the welcome page once linked. */
  | { kind: "open_options" }
  /** The options page: ask the daemon for the settings again. */
  | { kind: "settings_get" }
  /** The options page: change settings (fields as in `Permissions`; absent ones are kept). */
  | { kind: "put_settings"; settings: Partial<Permissions> }
  /** The options page's Show: the value comes back in the reply's `revealed`, never in the state. */
  | { kind: "profile_show"; key: string }
  | { kind: "profile_put"; key: string; value: string }
  | { kind: "profile_delete"; key: string };

function answerShow(key: string, value: string | undefined): void {
  for (const done of shows.get(key) ?? []) done(value);
  shows.delete(key);
}

/** Asks the daemon for one profile value; undefined if it refuses or does not answer. */
function showValue(key: string): Promise<string | undefined> {
  return new Promise((resolve) => {
    shows.set(key, [...(shows.get(key) ?? []), resolve]);
    setTimeout(() => answerShow(key, undefined), SHOW_TIMEOUT_MS);
    conn.send({ type: "profile_show", key });
  });
}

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
    ...(daemon !== undefined && { daemon }),
    approvals: [...approvals.list],
    attention: [...attentions.list],
    ...(runs.run !== undefined && { run: runs.run }),
    ...(runs.recap !== undefined && { recap: runs.recap }),
    takeover: runs.takeover,
    ...(permissions !== undefined && { permissions }),
    approvalsOff: lastOff,
    ...(permissionsError !== undefined && { permissionsError }),
  };
}

async function onPopupRequest(req: PopupRequest): Promise<PopupState> {
  switch (req.kind) {
    case "open_options":
      await chrome.runtime.openOptionsPage();
      break;
    case "settings_get":
      conn.send({ type: "settings_get" });
      break;
    case "put_settings":
      permissionsError = undefined;
      conn.send({ type: "settings_put", settings: req.settings });
      break;
    case "profile_show": {
      const value = await showValue(req.key);
      const state = await popupState();
      return value === undefined ? state : { ...state, revealed: { key: req.key, value } };
    }
    case "profile_put":
      permissionsError = undefined;
      conn.send({ type: "profile_put", key: req.key, value: req.value });
      break;
    case "profile_delete":
      permissionsError = undefined;
      conn.send({ type: "profile_delete", key: req.key });
      break;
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
    case "answer":
      approvals.answer(req.id, req.approve, req.remember);
      break;
    case "go_to_tab":
      await focusTab(req.tabId);
      break;
    case "stop":
      runs.stop();
      break;
    case "takeover":
      runs.setTakeover(req.tabId, req.on);
      break;
    case "open_extension_settings":
      await chrome.tabs.create({ url: `chrome://extensions/?id=${chrome.runtime.id}` });
      break;
    case "fix_attention":
      conn.send({ type: "attention_fix", id: req.id });
      break;
    case "decline_attention":
      conn.send({ type: "attention_decline", id: req.id });
      break;
    case "retry":
      conn.connect();
      break;
    case "nudge":
      conn.nudge();
      break;
    case "status_ask":
      conn.send({ type: "status_ask" });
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
    chrome.storage.session.get([OWNERS, APPROVALS_OFF]).catch(() => ({}) as Record<string, unknown>),
  ]);
  const owners = session[OWNERS];
  if (Array.isArray(owners)) {
    for (const [id, owner] of owners as [number, Owner][]) router.state.owners.set(id, owner);
  }
  router.state.anyTab = local[ANY_TAB] === true;
  lastOff = session[APPROVALS_OFF] === true;
}

// A fresh install has no Druzhe program to talk to yet; the welcome page says how to get it.
chrome.runtime.onInstalled.addListener((d) => {
  if (d.reason === chrome.runtime.OnInstalledReason.INSTALL) void chrome.tabs.create({ url: "welcome.html" }).catch(() => {});
});

// Restore first, so the first policy after welcome is the stored one; file access goes in the hello.
void Promise.all([restore(), checkFileAccess()]).finally(() => conn.connect());
