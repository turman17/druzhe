import { describe, expect, it } from "vitest";
import { Connection, type PortLike } from "../src/connection";
import { view, type PopupState } from "../src/view";

const base: PopupState = { status: "connected", version: "0.2.0", tabs: [], attached: 0, anyTab: false, approvals: [], attention: [] };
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
    expect(m.body).toEqual({ kind: "setup", command: "bagent setup" });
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
    expect(m.body).toEqual({ kind: "setup", command: "bagent setup", reason: message });
  });

  it("shows bagent ui and the last-seen time when the daemon is offline", () => {
    const m = view({ ...base, status: "offline", lastSeen: new Date(2026, 11, 2, 12, 1, 12).getTime() });
    expect(m.pill).toEqual({ tone: "danger", label: "Offline" });
    expect(m.body).toEqual({ kind: "offline", command: "bagent ui", lastSeen: "12:01:12" });
  });

  it("leaves out last seen when the daemon was never reached", () => {
    expect(view({ ...base, status: "offline" }).body).toEqual({ kind: "offline", command: "bagent ui" });
  });

  it("shows the connected state with the daemon mode and an empty tab list", () => {
    const m = view({ ...base, mode: "ui" }, 3);
    expect(m.pill).toEqual({ tone: "ok", label: "Connected" });
    expect(m.announce).toBe("Connected");
    expect(m.body).toEqual({ kind: "connected", rows: [["Daemon", "ui"]], tabs: [], anyTab: false, canAttach: true });
  });

  it("can't attach without a current tab", () => {
    expect(view(base)).toMatchObject({ body: { kind: "connected", canAttach: false } });
  });

  it("lists usable tabs with owner badges and what × does", () => {
    const m = view(
      {
        ...base,
        attached: 2,
        tabs: [
          { id: 20, owner: "agent", title: "Editor", url: "http://127.0.0.1:8000/editor" },
          { id: 7, owner: "user", title: "", url: "about:blank" },
        ],
      },
      7,
    );
    expect(m.pill).toEqual({ tone: "signal", label: "Attached" });
    expect(m.announce).toBe("Attached to 2 tabs");
    expect(m.body).toMatchObject({
      kind: "connected",
      tabs: [
        { id: 20, title: "Editor", host: "127.0.0.1:8000", badge: "Agent", remove: "Close Editor" },
        { id: 7, title: "about:blank", host: "about:blank", badge: "You", remove: "Release about:blank" },
      ],
      // The current tab is already listed.
      canAttach: false,
    });
  });

  it("counts tabs attached through Any tab and shows the switch on", () => {
    const m = view({ ...base, attached: 1, anyTab: true }, 3);
    expect(m.announce).toBe("Attached to 1 tab");
    expect(m.body).toMatchObject({ kind: "connected", tabs: [], anyTab: true, canAttach: true });
  });

  it("links the dashboard only when the welcome had a url", () => {
    expect(view(base).dashboardUrl).toBeUndefined();
    expect(view({ ...base, dashboardUrl: "http://127.0.0.1:3100/#token=t" }).dashboardUrl).toBe(
      "http://127.0.0.1:3100/#token=t",
    );
    expect(view(base).version).toBe("0.2.0");
  });
});
