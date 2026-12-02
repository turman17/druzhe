// Pure popup model: PopupState in, what to show out. popup.ts only turns this into DOM.

import type { ConnStatus } from "./connection";

export interface AttachedTab {
  id: number;
  title: string;
  url: string;
}

/** What the service worker tells the popup. */
export interface PopupState {
  status: ConnStatus;
  version: string;
  /** From the daemon's welcome: "daemon", "ui" or "mcp". */
  mode?: string;
  dashboardUrl?: string;
  tab?: AttachedTab;
  /** Epoch ms when the daemon link last went down. */
  lastSeen?: number;
}

export type Tone = "ok" | "warn" | "danger" | "signal" | "neutral";

export type Body =
  | { kind: "connecting" }
  | { kind: "setup"; command: string }
  | { kind: "offline"; command: string; lastSeen?: string }
  | { kind: "idle"; rows: [string, string][]; canAttach: boolean }
  | { kind: "attached"; title: string; origin: string };

export interface ViewModel {
  pill: { tone: Tone; label: string };
  /** Read out by the aria-live region when it changes. */
  announce: string;
  body: Body;
  dashboardUrl?: string;
  version: string;
}

/** `currentTabId` is the active tab in the popup's window, if any. */
export function view(s: PopupState, currentTabId?: number): ViewModel {
  const base = { version: s.version, ...(s.dashboardUrl !== undefined && { dashboardUrl: s.dashboardUrl }) };
  switch (s.status) {
    case "connecting":
      return { ...base, pill: { tone: "neutral", label: "Connecting" }, announce: "Connecting", body: { kind: "connecting" } };
    case "setup":
      return {
        ...base,
        pill: { tone: "warn", label: "Set up" },
        announce: "Set up needed",
        body: { kind: "setup", command: "bagent setup" },
      };
    case "offline":
      return {
        ...base,
        pill: { tone: "danger", label: "Offline" },
        announce: "Daemon offline",
        body: { kind: "offline", command: "bagent ui", ...(s.lastSeen !== undefined && { lastSeen: clock(s.lastSeen) }) },
      };
    case "connected":
      if (s.tab !== undefined) {
        return {
          ...base,
          pill: { tone: "signal", label: "Attached" },
          announce: `Attached to ${s.tab.title || origin(s.tab.url)}`,
          body: { kind: "attached", title: s.tab.title || s.tab.url, origin: origin(s.tab.url) },
        };
      }
      return {
        ...base,
        pill: { tone: "ok", label: "Connected" },
        announce: "Connected",
        body: {
          kind: "idle",
          rows: [
            ["Daemon", s.mode ?? "running"],
            ["Attached tab", "none"],
          ],
          canAttach: currentTabId !== undefined,
        },
      };
  }
}

function origin(url: string): string {
  try {
    return new URL(url).host || url;
  } catch {
    return url;
  }
}

/** Local HH:MM:SS. */
function clock(ms: number): string {
  const d = new Date(ms);
  return [d.getHours(), d.getMinutes(), d.getSeconds()].map((n) => String(n).padStart(2, "0")).join(":");
}
