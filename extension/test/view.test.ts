import { describe, expect, it } from "vitest";
import { Connection, type PortLike } from "../src/connection";
import type { Recap, Run } from "../src/runs";
import { panelView, updateLine, view, type PopupState } from "../src/view";

const base: PopupState = { status: "connected", version: "0.2.0", tabs: [], attached: 0, anyTab: false, approvals: [], attention: [], takeover: [] };
const FORBIDDEN = "Access to the specified native messaging host is forbidden.";
const NOT_FOUND = "Specified native messaging host not found.";

describe("view", () => {
  it("shows connecting before the bridge reports", () => {
    const m = view({ ...base, status: "connecting" });
    expect(m.pill).toEqual({ tone: "neutral", label: "Connecting" });
    expect(m.body).toEqual({ kind: "connecting" });
  });

  it("shows the setup command when the host is missing", () => {
    const m = view({ ...base, status: "setup" });
    expect(m.pill).toEqual({ tone: "warn", label: "Set up" });
    expect(m.announce).toBe("Set up needed");
    expect(m.body).toEqual({ kind: "setup", command: "druzhe connect" });
  });

  // The bug: Chrome refused the host (wrong extension id in allowed_origins) and the popup sat on Connecting.
  it.each([FORBIDDEN, NOT_FOUND])("maps Chrome's %j through the connection to Set up with the reason", (message) => {
    let lastError: string | undefined;
    let drop = () => {};
    const port: PortLike = {
      postMessage() {},
      disconnect() {},
      onMessage: { addListener() {} },
      onDisconnect: { addListener: (cb) => void (drop = cb) },
    };
    const conn = new Connection(() => port, () => lastError, { hello: () => ({ type: "pong" }), onMessage() {} });
    conn.connect();
    lastError = message;
    drop();
    const m = view({ ...base, status: conn.status, ...(conn.reason !== undefined && { reason: conn.reason }) });
    expect(m.pill).toEqual({ tone: "warn", label: "Set up" });
    expect(m.body).toEqual({ kind: "setup", command: "druzhe connect", reason: message });
  });

  it("shows druzhe ui and the last-seen time when the daemon is offline", () => {
    const m = view({ ...base, status: "offline", lastSeen: new Date(2026, 11, 2, 12, 1, 12).getTime() });
    expect(m.pill).toEqual({ tone: "danger", label: "Offline" });
    expect(m.body).toEqual({ kind: "offline", command: "druzhe ui", lastSeen: "12:01:12" });
  });

  it("leaves out last seen when the daemon was never reached", () => {
    expect(view({ ...base, status: "offline" }).body).toEqual({ kind: "offline", command: "druzhe ui" });
  });

  it("shows the connected state with the daemon mode and the tab count", () => {
    const m = view({ ...base, mode: "ui" });
    expect(m.pill).toEqual({ tone: "ok", label: "Connected" });
    expect(m.announce).toBe("Connected");
    expect(m.body).toEqual({ kind: "connected", rows: [["Daemon", "ui"], ["Tabs", "0"]] });
  });

  it("counts tabs attached through Any tab in the pill", () => {
    const m = view({ ...base, attached: 1, anyTab: true });
    expect(m.pill).toEqual({ tone: "signal", label: "Attached" });
    expect(m.announce).toBe("Attached to 1 tab");
  });

  it("shows the current step while a task runs, and Stopping after Stop", () => {
    const run: Run = { taskId: "act:mcp-1", steps: [{ summary: 'click "Publish"', status: "ok", tabId: 7, ts: 1 }], count: 1, tabId: 7, stopping: false };
    const m = view({ ...base, attached: 1, run });
    expect(m.pill).toEqual({ tone: "signal", label: "Working" });
    expect(m.announce).toBe('Working: click "Publish"');
    expect(m.body).toMatchObject({ kind: "connected", caption: 'click "Publish"' });
    expect(view({ ...base, run: { ...run, stopping: true } }).pill).toEqual({ tone: "neutral", label: "Stopping" });
  });

  it("says the user is driving over a running task", () => {
    const run: Run = { taskId: "t", steps: [], count: 0, tabId: null, stopping: false };
    expect(view({ ...base, run, takeover: [7] }).pill).toEqual({ tone: "warn", label: "You’re driving" });
  });

  it("links the dashboard only when the welcome had a url", () => {
    expect(view(base).dashboardUrl).toBeUndefined();
    expect(view({ ...base, dashboardUrl: "http://127.0.0.1:3100/#token=t" }).dashboardUrl).toBe(
      "http://127.0.0.1:3100/#token=t",
    );
    expect(view(base).version).toBe("0.2.0");
  });
});

describe("panelView", () => {
  const tabs: PopupState["tabs"] = [
    { id: 20, owner: "agent", title: "Editor", url: "http://127.0.0.1:8000/editor" },
    { id: 7, owner: "user", title: "", url: "about:blank" },
  ];

  it("shows only the status card while not connected", () => {
    const m = panelView({ ...base, status: "offline", tabs }, 7);
    expect(m.alert).toEqual({ kind: "offline", command: "druzhe ui" });
    expect(m.tabs).toBeUndefined();
    expect(m.takeover).toEqual([]);
  });

  it("lists usable tabs with owner badges and what × does", () => {
    const m = panelView({ ...base, attached: 2, tabs }, 7);
    expect(m.alert).toBeUndefined();
    expect(m.tabs).toEqual({
      rows: [
        { id: 20, title: "Editor", host: "127.0.0.1:8000", badge: "Agent", remove: "Close Editor" },
        { id: 7, title: "about:blank", host: "about:blank", badge: "You", remove: "Release about:blank" },
      ],
      anyTab: false,
      // The current tab is already listed.
      canAttach: false,
    });
  });

  it("can attach a current tab that is not listed, not without one", () => {
    expect(panelView(base, 3).tabs).toMatchObject({ canAttach: true });
    expect(panelView(base).tabs).toMatchObject({ canAttach: false });
  });

  it("shows the run's steps with a tone and status for the ones that did not just work", () => {
    const run: Run = {
      taskId: "t",
      steps: [
        { summary: "open editor", status: "ok", tabId: 20, ts: 1 },
        { summary: 'click "Publish"', status: "held", tabId: 20, ts: 2 },
        { summary: 'click "Delete"', status: "denied", tabId: 20, ts: 3 },
      ],
      count: 33,
      tabId: 20,
      stopping: false,
    };
    const m = panelView({ ...base, tabs, run }, 7);
    expect(m.run).toEqual({
      caption: 'click "Delete"',
      steps: [
        { summary: "open editor", tone: "ok" },
        { summary: 'click "Publish"', tone: "warn", status: "held" },
        { summary: 'click "Delete"', tone: "danger", status: "denied" },
      ],
      count: 33,
      stopping: false,
    });
    // Take over offers the run's tab, not the current one.
    expect(m.takeover).toEqual([{ tabId: 20, title: "Editor", on: false }]);
  });

  it("offers Take over on the current tab only when Druzhe may use it", () => {
    expect(panelView({ ...base, tabs }, 7).takeover).toEqual([{ tabId: 7, title: "about:blank", on: false }]);
    expect(panelView({ ...base, tabs }, 99).takeover).toEqual([]);
  });

  it("offers Hand back for driven tabs and does not repeat the target", () => {
    const m = panelView({ ...base, tabs, takeover: [20, 5] }, 20);
    expect(m.takeover).toEqual([
      { tabId: 20, title: "Editor", on: true },
      { tabId: 5, title: "this tab", on: true },
    ]);
  });

  it("keeps an approval above the run", () => {
    const run: Run = { taskId: "t", steps: [], count: 0, tabId: null, stopping: false };
    const approval = { id: 4, summary: "click", origin: "https://x.test", reason: "r", keys: [], expiresAt: 1 };
    const m = panelView({ ...base, run, approvals: [approval] });
    expect(m.alert).toMatchObject({ kind: "approval", id: 4 });
    expect(m.run).toMatchObject({ caption: "Starting" });
  });

  it("turns a recap into facts, leaving out what is unknown", () => {
    const recap: Recap = { taskId: "t", title: "Drafted a story", steps: 5, wallMs: 65_000, tokens: 45_000, costUsd: 0.031, flow: "publish-story" };
    expect(panelView({ ...base, recap }).recap).toEqual({
      title: "Drafted a story",
      facts: [["Steps", "5"], ["Time", "1 min 5 s"], ["Tokens", "45,000"], ["Cost", "$0.03"]],
      flow: "publish-story",
    });
    expect(panelView({ ...base, recap: { taskId: "f", title: "Replayed apply", steps: 4, wallMs: 2_100 } }).recap).toEqual({
      title: "Replayed apply",
      facts: [["Steps", "4"], ["Time", "2 s"]],
    });
  });

  it("links the flows page of the dashboard, keeping the token", () => {
    const m = panelView({ ...base, dashboardUrl: "http://127.0.0.1:3100/#token=t" });
    expect(m.flowsUrl).toBe("http://127.0.0.1:3100/?page=flows#token=t");
    expect(panelView(base).flowsUrl).toBeUndefined();
  });
});

describe("update line", () => {
  it("says a newer Druzhe is out, with What's new and Update", () => {
    expect(updateLine({ current: "0.1.0", latest: "0.1.2", url: "https://x.test/r" })).toEqual({
      text: "Druzhe 0.1.2 is available",
      tone: "neutral",
      url: "https://x.test/r",
      canUpdate: true,
    });
  });

  it("says nothing when up to date or not linked", () => {
    expect(updateLine({ current: "0.1.0" })).toBeUndefined();
    expect(updateLine(undefined)).toBeUndefined();
  });

  it("shows progress without a second Update, and an error with a retry", () => {
    expect(updateLine({ current: "0.1.0", latest: "0.1.2", progress: "Updating to 0.1.2…" })).toEqual({ text: "Updating to 0.1.2…", tone: "neutral", canUpdate: false });
    expect(updateLine({ current: "0.1.0", latest: "0.1.2", error: "update failed" })).toMatchObject({ tone: "danger", canUpdate: true });
  });
});
