// The gear (popup, side panel) and the welcome page's Settings: Druzhe's settings live on the
// dashboard, so this opens its Settings page. The daemon's welcome carries the dashboard URL when
// one runs; otherwise the daemon is asked to start one (`dashboard_open`). An open dashboard tab is
// reused. chrome.* stays behind `SettingsDeps` so this is unit-tested with fakes.

import type { ConnStatus } from "./connection";

export const OPENING = "Opening Druzhe settings…";
export const NOT_LINKED = "Druzhe isn't linked: start it (druzhe ui) and try again.";

export interface SettingsDeps {
  status(): ConnStatus;
  /** From the daemon's welcome or an earlier `dashboard` reply. */
  dashboardUrl(): string | undefined;
  /** Asks the daemon to serve a dashboard; resolves to its URL, rejects with the daemon's reason. */
  startDashboard(): Promise<string>;
  /** Tabs whose URL matches `pattern` (a Chrome match pattern). */
  findTabs(pattern: string): Promise<{ id: number; windowId: number }[]>;
  /** Points `tabId` at `url`, brings it to the front and focuses its window. */
  showTab(tabId: number, windowId: number, url: string): Promise<void>;
  createTab(url: string): Promise<void>;
}

/** The dashboard link with its Settings page selected; the token stays in the hash. */
export function settingsUrl(dashboard: string): string {
  const u = new URL(dashboard);
  u.search = "";
  u.searchParams.set("page", "settings");
  return u.toString();
}

/** Opens the dashboard's Settings, reusing an open dashboard tab; throws what to tell the user. */
export async function openSettings(d: SettingsDeps): Promise<string> {
  if (d.status() !== "connected") throw new Error(NOT_LINKED);
  const url = settingsUrl(d.dashboardUrl() ?? (await d.startDashboard()));
  const { origin } = new URL(url);
  const [open] = await d.findTabs(`${origin}/*`);
  if (open !== undefined) await d.showTab(open.id, open.windowId, url);
  else await d.createTab(url);
  return url;
}
