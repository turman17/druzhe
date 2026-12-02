// Pure popup model: PopupState in, what to show out. popup.ts only turns this into DOM.

import type { Approval } from "./approvals";
import type { Attention } from "./attention";
import type { ConnStatus } from "./connection";
import type { Owner } from "./router";

/** A tab Druzhe may use: opened by the agent or attached by the user. */
export interface UsableTab {
  id: number;
  title: string;
  url: string;
  owner: Owner;
}

/** What the service worker tells the popup. */
export interface PopupState {
  status: ConnStatus;
  version: string;
  /** From the daemon's welcome: "daemon", "ui" or "mcp". */
  mode?: string;
  dashboardUrl?: string;
  /** Chrome's message for the last failed connect to the bridge. */
  reason?: string;
  tabs: UsableTab[];
  /** How many tabs have the debugger attached, owned or not. */
  attached: number;
  anyTab: boolean;
  /** Epoch ms when the daemon link last went down. */
  lastSeen?: number;
  /** Waiting for the user, oldest first. */
  approvals: Approval[];
  /** Human checks waiting for the user, oldest first. */
  attention: Attention[];
}

export type Tone = "ok" | "warn" | "danger" | "signal" | "neutral";

export type Body =
  | { kind: "connecting" }
  | { kind: "setup"; command: string; reason?: string }
  | { kind: "offline"; command: string; lastSeen?: string }
  | { kind: "connected"; rows: [string, string][]; tabs: TabRow[]; anyTab: boolean; canAttach: boolean }
  | { kind: "attention"; id: number; site: string; message: string; tabId: number | null }
  | {
      kind: "approval";
      id: number;
      summary: string;
      origin: string;
      reason: string;
      keys: string[];
      /** The origin's host, for "Always allow on <site>". */
      site: string;
      /** "1 of N" when more than one waits. */
      position?: string;
      /** Deny is focused, so a stray Enter never approves. */
      focus: "deny";
    };

export interface TabRow {
  id: number;
  title: string;
  host: string;
  badge: "Agent" | "You";
  /** The × closes an agent tab and releases a user tab. */
  remove: string;
}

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
        body: { kind: "setup", command: "bagent setup", ...(s.reason !== undefined && { reason: s.reason }) },
      };
    case "offline":
      return {
        ...base,
        pill: { tone: "danger", label: "Offline" },
        announce: "Daemon offline",
        body: { kind: "offline", command: "bagent ui", ...(s.lastSeen !== undefined && { lastSeen: clock(s.lastSeen) }) },
      };
    case "connected": {
      const [first] = s.approvals;
      if (first !== undefined) {
        const n = s.approvals.length;
        return {
          ...base,
          pill: { tone: "warn", label: "Needs approval" },
          announce: `Needs approval: ${first.summary}`,
          body: {
            kind: "approval",
            id: first.id,
            summary: first.summary,
            origin: first.origin,
            reason: first.reason,
            keys: first.keys,
            site: origin(first.origin),
            ...(n > 1 && { position: `1 of ${n}` }),
            focus: "deny",
          },
        };
      }
      const [check] = s.attention;
      if (check !== undefined) {
        return {
          ...base,
          pill: { tone: "warn", label: "Needs you" },
          announce: `Needs you: solve the check on ${check.site}`,
          body: { kind: "attention", id: check.id, site: check.site, message: check.message, tabId: check.tabId },
        };
      }
      const { attached } = s;
      return {
        ...base,
        pill: attached > 0 ? { tone: "signal", label: "Attached" } : { tone: "ok", label: "Connected" },
        announce: attached > 0 ? `Attached to ${attached} ${attached === 1 ? "tab" : "tabs"}` : "Connected",
        body: {
          kind: "connected",
          rows: [["Daemon", s.mode ?? "running"]],
          tabs: s.tabs.map((t) => {
            const title = t.title || t.url;
            return {
              id: t.id,
              title,
              host: origin(t.url),
              badge: t.owner === "agent" ? "Agent" : "You",
              remove: t.owner === "agent" ? `Close ${title}` : `Release ${title}`,
            };
          }),
          anyTab: s.anyTab,
          canAttach: currentTabId !== undefined && !s.tabs.some((t) => t.id === currentTabId),
        },
      };
    }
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
