// Routes relay messages to the browser and browser events back to the daemon.
// chrome.* lives behind `Browser` and `Store` so this is unit-tested with fakes.

import type { CdpError, RelayMsg, TabInfo } from "./protocol";

export interface Debuggee {
  tabId: number;
  sessionId?: string;
}

export interface Browser {
  queryTabs(): Promise<TabInfo[]>;
  attach(tabId: number): Promise<void>;
  detach(tabId: number): Promise<void>;
  sendCommand(target: Debuggee, method: string, params: unknown): Promise<unknown>;
}

export interface Store {
  getToken(): Promise<string | undefined>;
  setToken(token: string): Promise<void>;
}

export interface RouterState {
  pairCode?: string;
  tabId?: number;
}

export class Router {
  state: RouterState = {};

  constructor(
    private browser: Browser,
    private store: Store,
    private send: (msg: RelayMsg) => void,
    private extVersion: string,
    private onChange: () => void = () => {},
  ) {}

  async hello(): Promise<RelayMsg> {
    const token = await this.store.getToken();
    return { type: "hello", ...(token !== undefined && { token }), ext_version: this.extVersion };
  }

  async handle(msg: RelayMsg): Promise<void> {
    switch (msg.type) {
      case "pair":
        this.update({ pairCode: msg.code });
        return;
      case "paired":
        await this.store.setToken(msg.token);
        this.update({ pairCode: undefined });
        return;
      case "ping":
        this.send({ type: "pong" });
        return;
      case "list_tabs":
        this.send({ type: "tabs", tabs: await this.browser.queryTabs() });
        return;
      case "attach":
        return this.attachTab(msg.tab_id);
      case "detach":
        return this.detachTab("daemon");
      case "cdp": {
        const { id, method, params, session_id } = msg;
        if (this.state.tabId === undefined) {
          this.send({ type: "cdp_result", id, error: { code: -32000, message: "no tab attached" } });
          return;
        }
        const target: Debuggee = { tabId: this.state.tabId, ...(session_id !== undefined && { sessionId: session_id }) };
        try {
          const result = await this.browser.sendCommand(target, method, params);
          this.send({ type: "cdp_result", id, ...(result != null && { result }) });
        } catch (e) {
          this.send({ type: "cdp_result", id, error: cdpError(e) });
        }
        return;
      }
      default:
        // The rest flow extension -> daemon only.
        return;
    }
  }

  async attachTab(tabId: number): Promise<void> {
    if (this.state.tabId === tabId) return;
    await this.detachTab();
    try {
      await this.browser.attach(tabId);
      this.update({ tabId });
      await this.browser.sendCommand({ tabId }, "Target.setAutoAttach", {
        autoAttach: true,
        waitForDebuggerOnStart: false,
        flatten: true,
      });
      this.send({ type: "attached", tab_id: tabId });
    } catch (e) {
      if (this.state.tabId === tabId) await this.detachTab();
      this.send({ type: "detached", tab_id: tabId, reason: `attach_failed: ${errorMessage(e)}` });
    }
  }

  /** With a `reason`, tells the daemon; internal detaches (switching tabs, failed attach) report otherwise. */
  async detachTab(reason?: string): Promise<void> {
    const { tabId } = this.state;
    if (tabId === undefined) return;
    this.update({ tabId: undefined });
    try {
      await this.browser.detach(tabId);
    } catch {
      // Already gone (tab closed or detached by the user).
    }
    if (reason !== undefined) this.send({ type: "detached", tab_id: tabId, reason });
  }

  onEvent(source: { tabId?: number; sessionId?: string }, method: string, params: unknown): void {
    if (source.tabId === undefined || source.tabId !== this.state.tabId) return;
    const { sessionId } = source;
    this.send({ type: "cdp_event", ...(sessionId !== undefined && { session_id: sessionId }), method, params: params ?? null });
  }

  onDetach(source: { tabId?: number }, reason: string): void {
    if (source.tabId === undefined || source.tabId !== this.state.tabId) return;
    this.update({ tabId: undefined });
    this.send({ type: "detached", tab_id: source.tabId, reason });
  }

  private update(patch: Partial<RouterState>): void {
    this.state = { ...this.state, ...patch };
    this.onChange();
  }
}

function errorMessage(e: unknown): string {
  return e instanceof Error ? e.message : String(e);
}

// chrome.debugger rejects with the CDP error serialized as JSON in the message when it has one.
function cdpError(e: unknown): CdpError {
  const message = errorMessage(e);
  try {
    const parsed = JSON.parse(message);
    if (Number.isInteger(parsed?.code) && typeof parsed?.message === "string") {
      return { code: parsed.code, message: parsed.message };
    }
  } catch {
    // Plain-text error from chrome (e.g. "Debugger is not attached").
  }
  return { code: -32000, message };
}
