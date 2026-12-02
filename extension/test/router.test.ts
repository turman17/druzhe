import { beforeEach, describe, expect, it } from "vitest";
import { proof } from "../src/auth";
import type { RelayMsg, TabInfo } from "../src/protocol";
import { Router, type Browser, type Debuggee, type Store } from "../src/router";

class FakeBrowser implements Browser {
  tabs: TabInfo[] = [{ id: 7, url: "https://x.test/", title: "X", active: true }];
  calls: string[] = [];
  commands: { target: Debuggee; method: string; params: unknown }[] = [];
  reply: (method: string) => unknown = () => ({ ok: true });
  attachError?: Error;

  async queryTabs() {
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

class FakeStore implements Store {
  token?: string;
  async getToken() {
    return this.token;
  }
  async setToken(t: string) {
    this.token = t;
  }
  async clearToken() {
    this.token = undefined;
  }
}

/** Runs the paired handshake as an honest daemon holding `token`. */
async function authenticate(r: Router, token = "tok"): Promise<void> {
  store.token = token;
  const hello = await r.hello();
  if (hello.type !== "hello" || hello.nonce === undefined) throw new Error("no nonce");
  await r.handle({ type: "challenge", nonce: "d1", proof: await proof(token, "daemon", hello.nonce, "d1") });
  sent = [];
}

let browser: FakeBrowser;
let store: FakeStore;
let sent: RelayMsg[];
let router: Router;

beforeEach(async () => {
  browser = new FakeBrowser();
  store = new FakeStore();
  sent = [];
  router = new Router(browser, store, (m) => sent.push(m), "0.1.0");
  await authenticate(router);
});

describe("Router handshake", () => {
  beforeEach(() => {
    store.token = undefined;
    router = new Router(browser, store, (m) => sent.push(m), "0.1.0");
  });

  it("says hello without a nonce before pairing", async () => {
    expect(await router.hello()).toEqual({ type: "hello", ext_version: "0.1.0" });
  });

  it("says hello with a fresh nonce, never the token, when paired", async () => {
    store.token = "tok";
    const a = await router.hello();
    const b = await router.hello();
    expect(a).toEqual({ type: "hello", nonce: expect.stringMatching(/^[0-9a-f]{64}$/), ext_version: "0.1.0" });
    expect(JSON.stringify(a)).not.toContain("tok");
    expect(a).not.toEqual(b);
  });

  it("shows the pairing code, then stores the issued token once the user confirms it", async () => {
    await router.hello();
    await router.handle({ type: "pair", code: "4821" });
    expect(router.state.pairCode).toBe("4821");
    await router.handle({ type: "paired", token: "tok" });
    expect(store.token).toBeUndefined();
    expect(sent).toEqual([]);
    await router.confirmPairCode("4821");
    expect(store.token).toBe("tok");
    expect(router.state.pairCode).toBeUndefined();
    // The ack: the daemon keeps the token only once it hears from us (L17).
    expect(sent).toEqual([{ type: "pong" }]);
    await router.handle({ type: "ping" });
    expect(sent).toEqual([{ type: "pong" }, { type: "pong" }]);
  });

  it("never stores a token the user did not confirm (port squatter on first run)", async () => {
    await router.hello();
    await router.handle({ type: "pair", code: "1111" });
    await router.handle({ type: "paired", token: "evil" });
    expect(store.token).toBeUndefined();
    expect(router.state.authed).toBe(false);
    await router.handle({ type: "list_tabs" });
    expect(sent).toEqual([]);
    // A code other than the one shown does not count.
    await router.confirmPairCode("2222");
    expect(store.token).toBeUndefined();
    // A new socket drops the held token.
    await router.hello();
    await router.confirmPairCode("1111");
    expect(store.token).toBeUndefined();
  });

  it("accepts the confirmation before the token arrives", async () => {
    await router.hello();
    await router.handle({ type: "pair", code: "4821" });
    await router.confirmPairCode("4821");
    expect(store.token).toBeUndefined();
    await router.handle({ type: "paired", token: "tok" });
    expect(store.token).toBe("tok");
    expect(router.state.authed).toBe(true);
    expect(sent).toEqual([{ type: "pong" }]);
  });

  it("ignores an unsolicited paired", async () => {
    store.token = "old";
    await router.hello();
    await router.handle({ type: "paired", token: "evil" });
    expect(store.token).toBe("old");
    store.token = undefined;
    await router.hello();
    await router.handle({ type: "paired", token: "evil" });
    expect(store.token).toBeUndefined();
  });

  it("does not take a pair after a new hello on another socket", async () => {
    await router.hello();
    await router.handle({ type: "pair", code: "1" });
    await router.hello();
    await router.handle({ type: "paired", token: "evil" });
    expect(store.token).toBeUndefined();
  });

  it("answers an honest challenge with its own proof and then serves commands", async () => {
    store.token = "tok";
    const hello = await router.hello();
    const nonce = hello.type === "hello" ? hello.nonce! : "";
    await router.handle({ type: "challenge", nonce: "d1", proof: await proof("tok", "daemon", nonce, "d1") });
    expect(sent).toEqual([{ type: "auth", proof: await proof("tok", "extension", "d1", nonce) }]);
    sent = [];
    await router.handle({ type: "list_tabs" });
    expect(sent).toEqual([{ type: "tabs", tabs: browser.tabs }]);
  });

  it("serves nothing to a server that cannot prove the token", async () => {
    store.token = "tok";
    await router.hello();
    await router.handle({ type: "challenge", nonce: "d1", proof: "00".repeat(32) });
    await router.handle({ type: "list_tabs" });
    await router.handle({ type: "attach", tab_id: 7 });
    await router.handle({ type: "cdp", id: 1, method: "Runtime.evaluate", params: {} });
    expect(sent).toEqual([]);
    expect(browser.calls).toEqual([]);
  });

  it("serves nothing before the handshake", async () => {
    store.token = "tok";
    await router.hello();
    await router.handle({ type: "list_tabs" });
    await router.handle({ type: "ping" });
    expect(sent).toEqual([]);
  });

  it("forgets the token on request", async () => {
    store.token = "tok";
    await router.forgetPairing();
    expect(store.token).toBeUndefined();
  });
});

describe("Router", () => {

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

  it("detaches the previous tab before attaching another", async () => {
    await router.handle({ type: "attach", tab_id: 7 });
    await router.handle({ type: "attach", tab_id: 8 });
    expect(browser.calls).toEqual(["attach 7", "detach 7", "attach 8"]);
  });

  it("reports a failed attach as detached", async () => {
    browser.attachError = new Error("Cannot access a chrome:// URL");
    await router.handle({ type: "attach", tab_id: 7 });
    expect(router.state.tabId).toBeUndefined();
    expect(sent).toEqual([
      { type: "detached", tab_id: 7, reason: "attach_failed: Cannot access a chrome:// URL" },
    ]);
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
