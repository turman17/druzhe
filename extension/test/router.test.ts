import { beforeEach, describe, expect, it } from "vitest";
import type { RelayMsg, TabInfo } from "../src/protocol";
import { NOT_ALLOWED, NOT_OWN, Router, type Browser, type Debuggee } from "../src/router";

const AUTO_ATTACH = {
  method: "Target.setAutoAttach",
  params: { autoAttach: true, waitForDebuggerOnStart: false, flatten: true },
};

class FakeBrowser implements Browser {
  tabs: TabInfo[] = [{ id: 7, url: "https://x.test/", title: "X", active: true, group: false }];
  groups: { id: number; title?: string }[] = [];
  calls: string[] = [];
  commands: { target: Debuggee; method: string; params: unknown }[] = [];
  reply: (method: string) => unknown = () => ({ ok: true });
  attachError?: Error;
  queryError?: Error;
  nextTab = 20;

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
  async createTab(url: string, active: boolean) {
    const id = this.nextTab++;
    this.calls.push(`create ${id} ${url} ${active}`);
    return { id, windowId: 1 };
  }
  async closeTab(tabId: number) {
    this.calls.push(`close ${tabId}`);
  }
  async activateTab(tabId: number) {
    this.calls.push(`activate ${tabId}`);
  }
  reload() {
    this.calls.push("reload");
  }
  async queryGroups(windowId?: number) {
    this.calls.push(`groups ${windowId ?? "all"}`);
    return this.groups;
  }
  async groupTab(tabId: number, groupId?: number) {
    this.calls.push(`group ${tabId} ${groupId ?? "new"}`);
    return groupId ?? 5;
  }
  async styleGroup(groupId: number, title: string, color: string) {
    this.calls.push(`style ${groupId} ${title} ${color}`);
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

/** Grants tab 7 to the user, as the popup does, and clears the log. */
async function userTab(tabId = 7) {
  await router.attachTab(tabId, "user");
  browser.calls = [];
  browser.commands = [];
  sent = [];
}

describe("Router", () => {
  it("reports file access in its hello once known", () => {
    expect(router.hello()).toEqual({ type: "hello", ext_version: "0.2.0" });
    expect(router.hello(false)).toEqual({ type: "hello", ext_version: "0.2.0", file_access: false });
    expect(router.hello(undefined, true)).toEqual({ type: "hello", ext_version: "0.2.0", unpacked: true });
  });

  it("says a plain hello with the extension version", () => {
    expect(router.hello()).toEqual({ type: "hello", ext_version: "0.2.0" });
  });

  it("answers ping with pong", async () => {
    await router.handle({ type: "ping" });
    expect(sent).toEqual([{ type: "pong" }]);
  });

  it("answers list_tabs with owner and allowed filled in", async () => {
    browser.tabs.push({ id: 8, url: "https://y.test/", title: "Y", active: false, group: true });
    await router.attachTab(8, "user");
    sent = [];
    await router.handle({ type: "list_tabs" });
    expect(sent).toEqual([
      {
        type: "tabs",
        tabs: [
          { id: 7, url: "https://x.test/", title: "X", active: true, group: false, allowed: false },
          { id: 8, url: "https://y.test/", title: "Y", active: false, group: true, owner: "user", allowed: true },
        ],
      },
    ]);
  });

  it("answers a failed list_tabs with an error", async () => {
    browser.queryError = new Error("boom");
    await router.handle({ type: "list_tabs" });
    expect(sent).toEqual([{ type: "error", message: "tabs: boom" }]);
  });

  it("ignores messages meant for the daemon", async () => {
    await router.handle({ type: "tabs", tabs: [] });
    expect(sent).toEqual([]);
  });
});

describe("access policy", () => {
  it("refuses to attach a tab the user did not give", async () => {
    await router.handle({ type: "attach", tab_id: 7 });
    expect(browser.calls).toEqual([]);
    expect(sent).toEqual([{ type: "error", message: NOT_ALLOWED }]);
    expect(NOT_ALLOWED).toBe("tab not allowed: ask the user to attach it in the Druzhe popup, or turn on Any tab");
  });

  it("attaches a user tab with flat auto-attach", async () => {
    router.state.owners.set(7, "user");
    await router.handle({ type: "attach", tab_id: 7 });
    expect(browser.calls).toEqual(["attach 7"]);
    expect(browser.commands).toEqual([{ target: { tabId: 7 }, ...AUTO_ATTACH }]);
    expect(router.state.attached).toEqual([7]);
    expect(sent).toEqual([{ type: "attached", tab_id: 7 }]);
  });

  it("attaches any tab while any_tab is on, without owning it", async () => {
    await router.setAnyTab(true);
    sent = [];
    await router.handle({ type: "attach", tab_id: 7 });
    expect(sent).toEqual([{ type: "attached", tab_id: 7 }]);
    expect(router.state.owners.has(7)).toBe(false);
  });

  it("takes any_tab from the daemon without echoing it back", async () => {
    await router.setAnyTab(true);
    expect(router.state.anyTab).toBe(true);
    expect(sent).toEqual([]);
  });

  it("turning any_tab off detaches the tabs only it allowed", async () => {
    await router.setAnyTab(true);
    await router.handle({ type: "attach", tab_id: 8 });
    await userTab(7);
    await router.setAnyTab(false);
    expect(router.state.attached).toEqual([7]);
    expect(sent).toEqual([{ type: "detached", tab_id: 8, reason: "policy" }]);
  });

  it("refuses to activate a tab it may not use", async () => {
    await router.handle({ type: "activate_tab", tab_id: 7 });
    expect(sent).toEqual([{ type: "error", message: NOT_ALLOWED }]);
    await userTab(7);
    await router.handle({ type: "activate_tab", tab_id: 7 });
    expect(browser.calls).toEqual(["activate 7"]);
    expect(sent).toEqual([]);
  });

  it("reloads itself when the daemon asks", async () => {
    await router.handle({ type: "reload" });
    expect(browser.calls).toEqual(["reload"]);
    expect(sent).toEqual([]);
  });
});

describe("owners", () => {
  it("a popup attach makes the tab the user's and tells the daemon", async () => {
    await router.attachTab(7, "user");
    expect(router.state.owners.get(7)).toBe("user");
    expect(sent).toEqual([{ type: "attached", tab_id: 7 }]);
  });

  it("a failed popup attach throws to the caller, grants nothing, and tells the daemon nothing", async () => {
    browser.attachError = new Error("nope");
    await expect(router.attachTab(7, "user")).rejects.toThrow("nope");
    expect(router.state.owners.size).toBe(0);
    expect(sent).toEqual([]);
  });

  it("a user tab stays allowed after chrome detaches it", async () => {
    await userTab(7);
    router.onDetach({ tabId: 7 }, "canceled_by_user");
    expect(sent).toEqual([{ type: "detached", tab_id: 7, reason: "canceled_by_user" }]);
    sent = [];
    await router.handle({ type: "attach", tab_id: 7 });
    expect(sent).toEqual([{ type: "attached", tab_id: 7 }]);
  });

  it("a closed tab loses its grant", async () => {
    await userTab(7);
    router.onTabRemoved(7);
    expect(router.state.owners.has(7)).toBe(false);
  });

  it("releasing a user tab from the popup detaches it and revokes access", async () => {
    await userTab(7);
    await router.removeTab(7);
    expect(browser.calls).toEqual(["detach 7"]);
    expect(router.state.owners.has(7)).toBe(false);
    expect(sent).toEqual([{ type: "detached", tab_id: 7, reason: "released" }]);
  });

  it("a release from the dashboard drops the grant like the popup's ×", async () => {
    await userTab(7);
    await router.handle({ type: "detach", tab_id: 7, release: true });
    expect(router.state.owners.has(7)).toBe(false);
    expect(router.state.attached).toEqual([]);
    expect(sent).toEqual([{ type: "detached", tab_id: 7, reason: "released" }]);
  });

  it("a plain detach from the daemon keeps the grant", async () => {
    await userTab(7);
    await router.handle({ type: "detach", tab_id: 7 });
    expect(router.state.owners.get(7)).toBe("user");
    expect(sent).toEqual([{ type: "detached", tab_id: 7, reason: "daemon" }]);
  });

  it("releasing a user tab keeps it attached while any_tab is on", async () => {
    await userTab(7);
    router.state.anyTab = true;
    await router.removeTab(7);
    expect(router.state.attached).toEqual([7]);
    expect(sent).toEqual([]);
  });
});

describe("open_tab, close_tab", () => {
  it("opens a tab in a new orange Druzhe group, attaches it as the agent's and replies opened", async () => {
    browser.groups = [{ id: 3, title: "Work" }];
    await router.handle({ type: "open_tab", url: "https://n.test/", active: true });
    expect(browser.calls).toEqual(["create 20 https://n.test/ true", "groups 1", "group 20 new", "style 5 Druzhe orange", "attach 20"]);
    expect(browser.commands).toEqual([{ target: { tabId: 20 }, ...AUTO_ATTACH }]);
    expect(router.state.owners.get(20)).toBe("agent");
    expect(router.state.attached).toEqual([20]);
    expect(sent).toEqual([{ type: "opened", tab_id: 20 }]);
  });

  it("reuses the window's Druzhe group", async () => {
    browser.groups = [{ id: 4, title: "Druzhe" }];
    await router.handle({ type: "open_tab", url: "https://n.test/", active: false });
    expect(browser.calls).toEqual(["create 20 https://n.test/ false", "groups 1", "group 20 4", "attach 20"]);
  });

  it("labels Druzhe's groups, and keeps using a labelled group", async () => {
    browser.groups = [{ id: 4, title: "Druzhe" }, { id: 3, title: "Work" }];
    await router.handle({ type: "group_label", label: "mail" });
    expect(browser.calls).toEqual(["groups all", "style 4 Druzhe · mail orange"]);
    browser.groups = [{ id: 4, title: "Druzhe · mail" }];
    browser.calls = [];
    await router.handle({ type: "open_tab", url: "https://n.test/", active: false });
    expect(browser.calls).toEqual(["create 20 https://n.test/ false", "groups 1", "group 20 4", "attach 20"]);
    browser.calls = [];
    await router.handle({ type: "group_label" });
    expect(browser.calls).toEqual(["groups all", "style 4 Druzhe orange"]);
    expect(sent).toEqual([{ type: "opened", tab_id: 20 }]);
  });

  it("answers a failed open with an error", async () => {
    browser.attachError = new Error("Cannot access a chrome:// URL");
    await router.handle({ type: "open_tab", url: "chrome://settings", active: false });
    expect(sent).toEqual([{ type: "error", message: "open_tab: Cannot access a chrome:// URL" }]);
  });

  it("closes an agent tab and reports it closed", async () => {
    await router.handle({ type: "open_tab", url: "https://n.test/", active: false });
    browser.calls = [];
    sent = [];
    await router.handle({ type: "close_tab", tab_id: 20 });
    expect(browser.calls).toEqual(["detach 20", "close 20"]);
    expect(router.state.attached).toEqual([]);
    expect(router.state.owners.has(20)).toBe(false);
    expect(sent).toEqual([{ type: "detached", tab_id: 20, reason: "closed" }]);
    // Chrome's own detach for the closed target is not reported twice.
    router.onDetach({ tabId: 20 }, "target_closed");
    expect(sent).toHaveLength(1);
  });

  it("refuses to close a user tab", async () => {
    await userTab(7);
    await router.handle({ type: "close_tab", tab_id: 7 });
    expect(browser.calls).toEqual([]);
    expect(sent).toEqual([{ type: "error", message: NOT_OWN }]);
    expect(NOT_OWN).toBe("only tabs Druzhe opened can be closed");
  });

  it("refuses to close a tab attached only through any_tab", async () => {
    router.state.anyTab = true;
    await router.handle({ type: "attach", tab_id: 7 });
    sent = [];
    await router.handle({ type: "close_tab", tab_id: 7 });
    expect(sent).toEqual([{ type: "error", message: NOT_OWN }]);
  });

  it("the popup's × closes an agent tab", async () => {
    await router.handle({ type: "open_tab", url: "https://n.test/", active: false });
    sent = [];
    await router.removeTab(20);
    expect(browser.calls.at(-1)).toBe("close 20");
    expect(sent).toEqual([{ type: "detached", tab_id: 20, reason: "closed" }]);
  });
});

describe("attach and detach", () => {
  it("keeps several tabs attached at once", async () => {
    await userTab(7);
    await router.attachTab(8, "user");
    expect(browser.calls).toEqual(["attach 8"]);
    expect(router.state.attached).toEqual([7, 8]);
  });

  it("answers an attach to a tab it already holds and makes it the last", async () => {
    // The daemon waits for `attached`; staying silent timed it out.
    await userTab(7);
    await router.attachTab(8, "user");
    sent = [];
    await router.handle({ type: "attach", tab_id: 7 });
    expect(browser.calls.filter((c) => c === "attach 7")).toHaveLength(0);
    expect(router.state.attached).toEqual([8, 7]);
    expect(sent).toEqual([{ type: "attached", tab_id: 7 }]);
  });

  it("answers a failed attach with an error", async () => {
    router.state.owners.set(7, "user");
    browser.attachError = new Error("Cannot access a chrome:// URL");
    await router.handle({ type: "attach", tab_id: 7 });
    expect(router.state.attached).toEqual([]);
    expect(sent).toEqual([{ type: "error", message: "attach: Cannot access a chrome:// URL" }]);
  });

  it("detaches again when auto-attach fails after attaching", async () => {
    router.state.owners.set(7, "user");
    browser.reply = () => {
      throw new Error("Target closed");
    };
    await router.handle({ type: "attach", tab_id: 7 });
    expect(browser.calls).toEqual(["attach 7", "detach 7"]);
    expect(router.state.attached).toEqual([]);
    expect(sent).toEqual([{ type: "error", message: "attach: Target closed" }]);
  });

  it("detaches the named tab, or the last one without an id, and reports it", async () => {
    await userTab(7);
    await router.attachTab(8, "user");
    sent = [];
    await router.handle({ type: "detach", tab_id: 7 });
    await router.handle({ type: "detach" });
    expect(browser.calls).toEqual(["attach 8", "detach 7", "detach 8"]);
    expect(router.state.attached).toEqual([]);
    expect(sent).toEqual([
      { type: "detached", tab_id: 7, reason: "daemon" },
      { type: "detached", tab_id: 8, reason: "daemon" },
    ]);
    // Detaching keeps the grant.
    expect(router.state.owners.get(7)).toBe("user");
  });

  it("notifies the daemon when chrome detaches a tab", async () => {
    await userTab(7);
    router.onDetach({ tabId: 7 }, "canceled_by_user");
    router.onDetach({ tabId: 9 }, "canceled_by_user");
    expect(router.state.attached).toEqual([]);
    expect(sent).toEqual([{ type: "detached", tab_id: 7, reason: "canceled_by_user" }]);
  });
});

describe("cdp routing", () => {
  beforeEach(async () => {
    await userTab(7);
    await router.attachTab(8, "user");
    browser.commands = [];
    sent = [];
  });

  it("routes by tab_id with the session id and replies with the result", async () => {
    browser.reply = () => ({ result: { value: 2 } });
    await router.handle({ type: "cdp", tab_id: 7, session_id: "S", id: 1, method: "Runtime.evaluate", params: { expression: "1+1" } });
    expect(browser.commands).toEqual([
      { target: { tabId: 7, sessionId: "S" }, method: "Runtime.evaluate", params: { expression: "1+1" } },
    ]);
    expect(sent).toEqual([{ type: "cdp_result", id: 1, result: { result: { value: 2 } } }]);
  });

  it("sends cdp without a tab_id to the tab attached last", async () => {
    await router.handle({ type: "cdp", id: 2, method: "Page.enable", params: null });
    expect(browser.commands).toEqual([{ target: { tabId: 8 }, method: "Page.enable", params: null }]);
  });

  it("returns a cdp error for a tab that is not attached", async () => {
    await router.handle({ type: "cdp", tab_id: 9, id: 3, method: "Page.enable", params: null });
    expect(browser.commands).toEqual([]);
    expect(sent).toEqual([{ type: "cdp_result", id: 3, error: { code: -32000, message: "tab 9 is not attached" } }]);
  });

  it("passes through the CDP error code from chrome", async () => {
    browser.reply = () => {
      throw new Error('{"code":-32601,"message":"\'Foo.bar\' wasn\'t found"}');
    };
    await router.handle({ type: "cdp", tab_id: 7, id: 3, method: "Foo.bar", params: null });
    expect(sent).toEqual([{ type: "cdp_result", id: 3, error: { code: -32601, message: "'Foo.bar' wasn't found" } }]);
  });

  it("tags debugger events with their tab and drops unattached ones", () => {
    router.onEvent({ tabId: 7, sessionId: "S" }, "Page.loadEventFired", { timestamp: 1.5 });
    router.onEvent({ tabId: 8 }, "Target.attachedToTarget", { sessionId: "S" });
    router.onEvent({ tabId: 9 }, "Page.loadEventFired", {});
    expect(sent).toEqual([
      { type: "cdp_event", tab_id: 7, session_id: "S", method: "Page.loadEventFired", params: { timestamp: 1.5 } },
      { type: "cdp_event", tab_id: 8, method: "Target.attachedToTarget", params: { sessionId: "S" } },
    ]);
  });
});

describe("no tab attached", () => {
  it("returns a cdp error", async () => {
    await router.handle({ type: "cdp", id: 2, method: "Page.enable", params: null });
    expect(sent).toEqual([{ type: "cdp_result", id: 2, error: { code: -32000, message: "no tab attached" } }]);
  });

  it("ignores a detach", async () => {
    await router.handle({ type: "detach" });
    expect(sent).toEqual([]);
  });
});
