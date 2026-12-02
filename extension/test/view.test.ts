import { describe, expect, it } from "vitest";
import { view, type PopupState } from "../src/view";

const base: PopupState = { status: "connected", version: "0.2.0" };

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

  it("shows bagent ui and the last-seen time when the daemon is offline", () => {
    const m = view({ ...base, status: "offline", lastSeen: new Date(2026, 11, 2, 12, 1, 12).getTime() });
    expect(m.pill).toEqual({ tone: "danger", label: "Offline" });
    expect(m.body).toEqual({ kind: "offline", command: "bagent ui", lastSeen: "12:01:12" });
  });

  it("leaves out last seen when the daemon was never reached", () => {
    expect(view({ ...base, status: "offline" }).body).toEqual({ kind: "offline", command: "bagent ui" });
  });

  it("shows the connected idle state with the daemon mode", () => {
    const m = view({ ...base, mode: "ui" }, 3);
    expect(m.pill).toEqual({ tone: "ok", label: "Connected" });
    expect(m.body).toEqual({
      kind: "idle",
      rows: [
        ["Daemon", "ui"],
        ["Attached tab", "none"],
      ],
      canAttach: true,
    });
  });

  it("can't attach without a current tab", () => {
    expect(view(base)).toMatchObject({ body: { kind: "idle", canAttach: false } });
  });

  it("shows the attached tab's title and host", () => {
    const m = view({ ...base, tab: { id: 7, title: "Wikipedia", url: "https://en.wikipedia.org/wiki/Kyiv" } }, 7);
    expect(m.pill).toEqual({ tone: "signal", label: "Attached" });
    expect(m.announce).toBe("Attached to Wikipedia");
    expect(m.body).toEqual({ kind: "attached", title: "Wikipedia", origin: "en.wikipedia.org" });
  });

  it("falls back to the url for an untitled or odd tab", () => {
    const m = view({ ...base, tab: { id: 7, title: "", url: "about:blank" } });
    expect(m.body).toEqual({ kind: "attached", title: "about:blank", origin: "about:blank" });
  });

  it("links the dashboard only when the welcome had a url", () => {
    expect(view(base).dashboardUrl).toBeUndefined();
    expect(view({ ...base, dashboardUrl: "http://127.0.0.1:3100/#token=t" }).dashboardUrl).toBe(
      "http://127.0.0.1:3100/#token=t",
    );
    expect(view(base).version).toBe("0.2.0");
  });
});
