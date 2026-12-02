import { beforeEach, describe, expect, it } from "vitest";
import type { RelayMsg, TabInfo } from "../src/protocol";
import { Router, type Browser, type Debuggee } from "../src/router";

class FakeBrowser implements Browser {
  tabs: TabInfo[] = [{ id: 7, url: "https://x.test/", title: "X", active: true }];
  calls: string[] = [];
  commands: { target: Debuggee; method: string; params: unknown }[] = [];
  reply: (method: string) => unknown = () => ({ ok: true });
  attachError?: Error;
  queryError?: Error;

  async queryTabs() {
    if (this.queryError) throw this.queryError;
    return this.tabs;
  }
  async attach(tabId: number) {
    this.calls.push(`attach ${tabId}`);
    if (this.attachError) throw this.attachError;
  }
  async detach(tabId: number) {
    this.calls.push(`detach ${tabId}`);
  }
  async sendCommand(target: Debuggee, method: string, params: unknown) {
    this.commands.push({ target, method, params });
    return this.reply(method);
  }
}

let browser: FakeBrowser;
let sent: RelayMsg[];
let router: Router;

beforeEach(() => {
  browser = new FakeBrowser();
  sent = [];
  router = new Router(browser, (m) => sent.push(m), "0.2.0");
});

describe("Router", () => {
  it("says a plain hello with the extension version", () => {
    expect(router.hello()).toEqual({ type: "hello", ext_version: "0.2.0" });
  });

  it("answers list_tabs with the tab list", async () => {
    await router.handle({ type: "list_tabs" });
    expect(sent).toEqual([{ type: "tabs", tabs: browser.tabs }]);
  });

  it("attaches and turns on flat auto-attach", async () => {
    await router.handle({ type: "attach", tab_id: 7 });
    expect(browser.calls).toEqual(["attach 7"]);
    expect(browser.commands).toEqual([
      {
        target: { tabId: 7 },
        method: "Target.setAutoAttach",
        params: { autoAttach: true, waitForDebuggerOnStart: false, flatten: true },
      },
    ]);
    expect(router.state.tabId).toBe(7);
    expect(sent).toEqual([{ type: "attached", tab_id: 7 }]);
  });

  it("reports an attach started from the popup", async () => {
    await router.attachTab(7);
    expect(sent).toEqual([{ type: "attached", tab_id: 7 }]);
  });

  it("answers ping with pong", async () => {
    await router.handle({ type: "ping" });
    expect(sent).toEqual([{ type: "pong" }]);
  });

  it("answers an attach to the tab it already holds", async () => {
    // The daemon waits for `attached`; staying silent timed it out.
    await router.handle({ type: "attach", tab_id: 7 });
    sent.length = 0;
    await router.handle({ type: "attach", tab_id: 7 });
    expect(browser.calls.filter((c) => c === "attach 7")).toHaveLength(1);
    expect(sent).toEqual([{ type: "attached", tab_id: 7 }]);
  });

  it("detaches the previous tab before attaching another", async () => {
    await router.handle({ type: "attach", tab_id: 7 });
    await router.handle({ type: "attach", tab_id: 8 });
    expect(browser.calls).toEqual(["attach 7", "detach 7", "attach 8"]);
  });

  it("answers a failed attach with an error", async () => {
    browser.attachError = new Error("Cannot access a chrome:// URL");
    await router.handle({ type: "attach", tab_id: 7 });
    expect(router.state.tabId).toBeUndefined();
    expect(sent).toEqual([{ type: "error", message: "attach: Cannot access a chrome:// URL" }]);
  });

  it("detaches again when auto-attach fails after attaching", async () => {
    browser.reply = () => {
      throw new Error("Target closed");
    };
    await router.handle({ type: "attach", tab_id: 7 });
    expect(browser.calls).toEqual(["attach 7", "detach 7"]);
    expect(router.state.tabId).toBeUndefined();
    expect(sent).toEqual([{ type: "error", message: "attach: Target closed" }]);
  });

  it("throws a failed popup attach to the caller without telling the daemon", async () => {
    browser.attachError = new Error("nope");
    await expect(router.attachTab(7)).rejects.toThrow("nope");
    expect(sent).toEqual([]);
  });

  it("answers a failed list_tabs with an error", async () => {
    browser.queryError = new Error("boom");
    await router.handle({ type: "list_tabs" });
    expect(sent).toEqual([{ type: "error", message: "tabs: boom" }]);
  });

  it("detaches on request", async () => {
    await router.handle({ type: "attach", tab_id: 7 });
    await router.handle({ type: "detach" });
    expect(browser.calls).toEqual(["attach 7", "detach 7"]);
    expect(router.state.tabId).toBeUndefined();
  });

  it("reports a daemon detach", async () => {
    await router.handle({ type: "attach", tab_id: 7 });
    sent = [];
    await router.handle({ type: "detach" });
    expect(sent).toEqual([{ type: "detached", tab_id: 7, reason: "daemon" }]);
  });

  it("reports a popup detach", async () => {
    await router.attachTab(7);
    sent = [];
    await router.detachTab("popup");
    expect(sent).toEqual([{ type: "detached", tab_id: 7, reason: "popup" }]);
  });

  it("forwards cdp with the session id and replies with the result", async () => {
    await router.handle({ type: "attach", tab_id: 7 });
    browser.commands = [];
    sent = [];
    browser.reply = () => ({ result: { value: 2 } });
    await router.handle({ type: "cdp", session_id: "S", id: 1, method: "Runtime.evaluate", params: { expression: "1+1" } });
    expect(browser.commands).toEqual([
      { target: { tabId: 7, sessionId: "S" }, method: "Runtime.evaluate", params: { expression: "1+1" } },
    ]);
    expect(sent).toEqual([{ type: "cdp_result", id: 1, result: { result: { value: 2 } } }]);
  });

  it("returns a cdp error when no tab is attached", async () => {
    await router.handle({ type: "cdp", id: 2, method: "Page.enable", params: null });
    expect(sent).toEqual([{ type: "cdp_result", id: 2, error: { code: -32000, message: "no tab attached" } }]);
  });

  it("passes through the CDP error code from chrome", async () => {
    await router.handle({ type: "attach", tab_id: 7 });
    sent = [];
    browser.reply = () => {
      throw new Error('{"code":-32601,"message":"\'Foo.bar\' wasn\'t found"}');
    };
    await router.handle({ type: "cdp", id: 3, method: "Foo.bar", params: null });
    expect(sent).toEqual([{ type: "cdp_result", id: 3, error: { code: -32601, message: "'Foo.bar' wasn't found" } }]);
  });

  it("forwards debugger events from the attached tab with the session id", async () => {
    await router.handle({ type: "attach", tab_id: 7 });
    sent = [];
    router.onEvent({ tabId: 7, sessionId: "S" }, "Page.loadEventFired", { timestamp: 1.5 });
    router.onEvent({ tabId: 7 }, "Target.attachedToTarget", { sessionId: "S" });
    router.onEvent({ tabId: 9 }, "Page.loadEventFired", {});
    expect(sent).toEqual([
      { type: "cdp_event", session_id: "S", method: "Page.loadEventFired", params: { timestamp: 1.5 } },
      { type: "cdp_event", method: "Target.attachedToTarget", params: { sessionId: "S" } },
    ]);
  });

  it("notifies the daemon when chrome detaches the tab", async () => {
    await router.handle({ type: "attach", tab_id: 7 });
    sent = [];
    router.onDetach({ tabId: 7 }, "canceled_by_user");
    expect(router.state.tabId).toBeUndefined();
    expect(sent).toEqual([{ type: "detached", tab_id: 7, reason: "canceled_by_user" }]);
  });

  it("ignores messages meant for the daemon", async () => {
    await router.handle({ type: "tabs", tabs: [] });
    expect(sent).toEqual([]);
  });
});
