import { describe, expect, it } from "vitest";
import manifest from "../static/manifest.json";
import type { ConnStatus } from "../src/connection";
import { NOT_LINKED, openSettings, settingsUrl, type SettingsDeps } from "../src/settings";

const DASH = "http://127.0.0.1:3100/#token=t";
const SETTINGS = "http://127.0.0.1:3100/?page=settings#token=t";

function fake(over: { status?: ConnStatus; dashboardUrl?: string; started?: string | Error; open?: { id: number; windowId: number }[] } = {}) {
  const calls: string[] = [];
  const deps: SettingsDeps = {
    status: () => over.status ?? "connected",
    dashboardUrl: () => over.dashboardUrl,
    async startDashboard() {
      calls.push("start");
      if (over.started instanceof Error) throw over.started;
      return over.started ?? "http://127.0.0.1:4100/#token=n";
    },
    async findTabs(pattern) {
      calls.push(`find ${pattern}`);
      return over.open ?? [];
    },
    async showTab(tabId, windowId, url) {
      calls.push(`show ${tabId} ${windowId} ${url}`);
    },
    async createTab(url) {
      calls.push(`create ${url}`);
    },
  };
  return { deps, calls };
}

describe("settingsUrl", () => {
  it("selects the Settings page and keeps the token in the hash", () => {
    expect(settingsUrl(DASH)).toBe(SETTINGS);
    expect(settingsUrl("http://127.0.0.1:3100/?page=flows#token=t")).toBe(SETTINGS);
  });
});

describe("the gear", () => {
  it("opens the running dashboard's Settings", async () => {
    const { deps, calls } = fake({ dashboardUrl: DASH });
    await expect(openSettings(deps)).resolves.toBe(SETTINGS);
    expect(calls).toEqual(["find http://127.0.0.1:3100/*", `create ${SETTINGS}`]);
  });

  it("asks the daemon to start a dashboard when none runs", async () => {
    const { deps, calls } = fake();
    await openSettings(deps);
    expect(calls).toEqual(["start", "find http://127.0.0.1:4100/*", "create http://127.0.0.1:4100/?page=settings#token=n"]);
  });

  it("reuses an open dashboard tab instead of opening another", async () => {
    const { deps, calls } = fake({ dashboardUrl: DASH, open: [{ id: 5, windowId: 2 }] });
    await openSettings(deps);
    expect(calls).toEqual(["find http://127.0.0.1:3100/*", `show 5 2 ${SETTINGS}`]);
  });

  it("says why when Druzhe isn't linked, and opens nothing", async () => {
    const { deps, calls } = fake({ status: "offline", dashboardUrl: DASH });
    await expect(openSettings(deps)).rejects.toThrow(NOT_LINKED);
    expect(calls).toEqual([]);
  });

  it("passes the daemon's reason on when it can't start a dashboard", async () => {
    const { deps, calls } = fake({ started: new Error("bind 127.0.0.1:0: denied") });
    await expect(openSettings(deps)).rejects.toThrow("bind 127.0.0.1:0: denied");
    expect(calls).toEqual(["start"]);
  });
});

describe("manifest", () => {
  it("has no options page: settings live on the dashboard", () => {
    expect("options_ui" in manifest || "options_page" in manifest).toBe(false);
  });
});
