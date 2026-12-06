// Pure popup and side panel models: PopupState in, what to show out. popup.ts and sidepanel.ts
// only turn these into DOM.

import type { Approval } from "./approvals";
import { isNotice, type Attention } from "./attention";
import type { ConnStatus } from "./connection";
import type { AgentStatus, Sending } from "./protocol";
import type { Owner } from "./router";
import { duration, type Recap, type Run } from "./runs";

/** The banner the popup and side panel show while approvals are off. */
export const OFF_BANNER = "Approvals off: Druzhe sends without asking you.";

/** A tab Druzhe may use: opened by the agent or attached by the user. */
export interface UsableTab {
  id: number;
  title: string;
  url: string;
  owner: Owner;
}

/** What the service worker tells the popup and the side panel. */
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
  /** The task the daemon is running, if it reported one. */
  run?: Run;
  /** The last finished task. */
  recap?: Recap;
  /** Tabs the user is driving; the daemon is paused on them. */
  takeover: number[];
  /** The daemon's version and agents, once it answered `status_ask`. */
  daemon?: DaemonStatus;
  /** Approvals were off when the daemon last said (kept while it is away). */
  approvalsOff?: boolean;
  /** Druzhe versions and an update the user started, from the daemon. */
  update?: UpdateInfo;
}

export interface UpdateInfo {
  current: string;
  /** Only when newer than `current`. */
  latest?: string;
  url?: string;
  progress?: string;
  error?: string;
}

/** The popup's and side panel's update line, while there is something to say. */
export interface UpdateLine {
  text: string;
  tone: "neutral" | "danger";
  /** "What's new". */
  url?: string;
  /** Show the Update button. */
  canUpdate: boolean;
}

export function updateLine(u: UpdateInfo | undefined): UpdateLine | undefined {
  if (u === undefined) return undefined;
  if (u.error !== undefined) return { text: u.error, tone: "danger", ...(u.url !== undefined && { url: u.url }), canUpdate: u.latest !== undefined };
  if (u.progress !== undefined) return { text: u.progress, tone: "neutral", canUpdate: false };
  if (u.latest === undefined) return undefined;
  return { text: `Druzhe ${u.latest} is available`, tone: "neutral", ...(u.url !== undefined && { url: u.url }), canUpdate: true };
}

export interface DaemonStatus {
  version: string;
  agents: AgentStatus[];
}

export type Tone = "ok" | "warn" | "danger" | "signal" | "neutral";

export type Body =
  | { kind: "connecting" }
  | { kind: "setup"; command: string; reason?: string }
  | { kind: "offline"; command: string; lastSeen?: string }
  | { kind: "connected"; rows: [string, string][]; caption?: string }
  | {
      kind: "attention";
      id: number;
      /** The attention's kind: `captcha`, `check` or a notice (`file_access`, ...). */
      notice: string;
      site: string;
      /** What the card says: fixed text plus the site, never page text. */
      text: string;
      tabId: number | null;
      /** The one button that fixes it, if there is one here. */
      fix?: Fix;
      /** "Not now" for a notice: the waiting action fails as declined. */
      decline?: Fix;
    }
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
      sending?: SendingView;
      /** Deny is focused, so a stray Enter never approves. */
      focus: "deny";
    };

/** A card's one fix button and what it asks the service worker. */
export interface Fix {
  label: string;
  req:
    | { kind: "go_to_tab"; tabId: number }
    | { kind: "attach_tab"; tabId: number }
    | { kind: "open_extension_settings" }
    | { kind: "fix_attention"; id: number }
    | { kind: "decline_attention"; id: number };
}

/** The button that fixes `a`: a tab to go to, a setting to open, or the daemon's fix. */
export function fixFor(a: Attention): Fix | undefined {
  switch (a.kind) {
    case "file_access":
      return { label: "Open extension settings", req: { kind: "open_extension_settings" } };
    case "restricted_page":
      return { label: "Done, continue", req: { kind: "fix_attention", id: a.id } };
    case "allowlist":
      return { label: "Allow this site", req: { kind: "fix_attention", id: a.id } };
    case "upload_folder":
      // No folder: the file is in the home folder or the root, which is never offered.
      return a.site === "" ? undefined : { label: "Allow this folder", req: { kind: "fix_attention", id: a.id } };
    case "tab_access":
      return a.tabId === null ? undefined : { label: "Hand this tab to Druzhe", req: { kind: "attach_tab", tabId: a.tabId } };
    default:
      return a.tabId === null ? undefined : { label: "Go to tab", req: { kind: "go_to_tab", tabId: a.tabId } };
  }
}

/** The held request: `POST x.test/editor/publish` and its fields. Page data: render as text only. */
export interface SendingView {
  target: string;
  fields: [string, string][];
  /** More fields or body than shown. */
  more: boolean;
}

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
  /** Shown above everything while the user's "Don't ask me" is on. */
  banner?: string;
  /** Read out by the aria-live region when it changes. */
  announce: string;
  body: Body;
  dashboardUrl?: string;
  version: string;
}

export function view(s: PopupState): ViewModel {
  const base = {
    version: s.version,
    ...(s.dashboardUrl !== undefined && { dashboardUrl: s.dashboardUrl }),
    ...(s.approvalsOff === true && { banner: OFF_BANNER }),
  };
  switch (s.status) {
    case "connecting":
      return { ...base, pill: { tone: "neutral", label: "Connecting" }, announce: "Connecting", body: { kind: "connecting" } };
    case "setup":
      return {
        ...base,
        pill: { tone: "warn", label: "Set up" },
        announce: "Set up needed",
        body: { kind: "setup", command: "druzhe connect", ...(s.reason !== undefined && { reason: s.reason }) },
      };
    case "offline":
      return {
        ...base,
        pill: { tone: "danger", label: "Offline" },
        announce: "Daemon offline",
        body: { kind: "offline", command: "druzhe ui", ...(s.lastSeen !== undefined && { lastSeen: clock(s.lastSeen) }) },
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
            ...(first.sending !== undefined && { sending: sendingView(first.sending) }),
            focus: "deny",
          },
        };
      }
      const [check] = s.attention;
      if (check !== undefined) {
        const text = isNotice(check.kind) ? check.message : `Solve the check on ${check.site}. Druzhe continues by itself.`;
        const fix = fixFor(check);
        const decline: Fix | undefined = isNotice(check.kind) ? { label: "Not now", req: { kind: "decline_attention", id: check.id } } : undefined;
        return {
          ...base,
          pill: { tone: "warn", label: "Needs you" },
          announce: isNotice(check.kind) ? `Needs you: ${check.message}` : `Needs you: solve the check on ${check.site}`,
          body: {
            kind: "attention",
            id: check.id,
            notice: check.kind,
            site: check.site,
            text,
            tabId: check.tabId,
            ...(fix !== undefined && { fix }),
            ...(decline !== undefined && { decline }),
          },
        };
      }
      return {
        ...base,
        ...live(s),
        body: {
          kind: "connected",
          rows: [
            ["Daemon", s.mode ?? "running"],
            ["Tabs", String(s.tabs.length)],
          ],
          ...(s.run !== undefined && { caption: caption(s.run) }),
        },
      };
    }
  }
}

/** Pill and announcement when nothing waits for the user. */
function live(s: PopupState): Pick<ViewModel, "pill" | "announce"> {
  if (s.takeover.length > 0) return { pill: { tone: "warn", label: "You’re driving" }, announce: "You’re driving; Druzhe is paused" };
  if (s.run !== undefined) {
    return s.run.stopping
      ? { pill: { tone: "neutral", label: "Stopping" }, announce: "Stopping" }
      : { pill: { tone: "signal", label: "Working" }, announce: `Working: ${caption(s.run)}` };
  }
  const { attached } = s;
  return attached > 0
    ? { pill: { tone: "signal", label: "Attached" }, announce: `Attached to ${attached} ${attached === 1 ? "tab" : "tabs"}` }
    : { pill: { tone: "ok", label: "Connected" }, announce: "Connected" };
}

function caption(run: Run): string {
  return run.steps.at(-1)?.summary ?? "Starting";
}

export function sendingView(x: Sending): SendingView {
  let target = x.url;
  try {
    const u = new URL(x.url);
    target = u.host + u.pathname;
  } catch {
    // Not a URL: show it as sent.
  }
  return { target: `${x.method} ${target}`, fields: (x.fields ?? []).map((f) => [f.name, f.value]), more: x.truncated };
}

export type StepTone = "ok" | "warn" | "danger";

export interface StepRow {
  summary: string;
  tone: StepTone;
  /** Shown next to the step when it did not just work. */
  status?: string;
}

export interface TakeoverRow {
  tabId: number;
  title: string;
  /** The user is driving it. */
  on: boolean;
}

export interface PanelModel {
  pill: ViewModel["pill"];
  banner?: string;
  announce: string;
  version: string;
  dashboardUrl?: string;
  /** The dashboard's flows library. */
  flowsUrl?: string;
  /** Not connected, an approval or a human check: the popup's body, shown above the rest. */
  alert?: Body;
  /** Connected only from here on. */
  run?: { caption: string; steps: StepRow[]; count: number; stopping: boolean };
  takeover: TakeoverRow[];
  recap?: { title: string; facts: [string, string][]; flow?: string; gif?: string };
  tabs?: { rows: TabRow[]; anyTab: boolean; canAttach: boolean };
}

const STEP_TONE: Record<string, StepTone> = { ok: "ok", held: "warn", denied: "danger", failed: "danger" };

/** `currentTabId` is the active tab in the panel's window, if any. */
export function panelView(s: PopupState, currentTabId?: number): PanelModel {
  const m = view(s);
  const base = {
    pill: m.pill,
    announce: m.announce,
    version: m.version,
    ...(m.banner !== undefined && { banner: m.banner }),
    ...(m.dashboardUrl !== undefined && { dashboardUrl: m.dashboardUrl, flowsUrl: flowsUrl(m.dashboardUrl) }),
  };
  if (s.status !== "connected") return { ...base, alert: m.body, takeover: [] };
  const title = (id: number) => {
    const t = s.tabs.find((x) => x.id === id);
    return t ? t.title || t.url : "this tab";
  };
  // The run's tab, else the current tab if Druzhe may use it: the one the user would take over.
  const target = s.run?.tabId ?? (s.tabs.some((t) => t.id === currentTabId) ? currentTabId : undefined);
  const takeover: TakeoverRow[] = s.takeover.map((tabId) => ({ tabId, title: title(tabId), on: true }));
  if (target != null && !s.takeover.includes(target)) takeover.push({ tabId: target, title: title(target), on: false });
  return {
    ...base,
    ...(m.body.kind !== "connected" && { alert: m.body }),
    ...(s.run !== undefined && {
      run: {
        caption: caption(s.run),
        steps: s.run.steps.map((x) => {
          const tone = STEP_TONE[x.status] ?? "warn";
          return { summary: x.summary, tone, ...(x.status !== "ok" && { status: x.status }) };
        }),
        count: s.run.count,
        stopping: s.run.stopping,
      },
    }),
    takeover,
    ...(s.recap !== undefined && { recap: recapView(s.recap) }),
    tabs: {
      rows: s.tabs.map((t) => {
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

function recapView(r: Recap): NonNullable<PanelModel["recap"]> {
  const facts: [string, string][] = [
    ["Steps", String(r.steps)],
    ["Time", duration(r.wallMs)],
  ];
  if (r.tokens !== undefined) facts.push(["Tokens", r.tokens.toLocaleString("en-US")]);
  if (r.costUsd !== undefined) facts.push(["Cost", `$${r.costUsd.toFixed(2)}`]);
  return { title: r.title, facts, ...(r.flow !== undefined && { flow: r.flow }), ...(r.gif !== undefined && { gif: r.gif }) };
}

/** The dashboard link with its flows page selected; the token stays in the hash. */
function flowsUrl(dashboard: string): string | undefined {
  try {
    const u = new URL(dashboard);
    u.searchParams.set("page", "flows");
    return u.toString();
  } catch {
    return undefined;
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
