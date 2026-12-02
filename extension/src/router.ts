// Routes relay messages to the browser and browser events back to the daemon.
// chrome.* lives behind `Browser` so this is unit-tested with fakes.
//
// No handshake: Chrome only starts our native host (its allowed_origins pins this extension's id),
// and only the same user can open the daemon socket behind it.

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

export interface RouterState {
  tabId?: number;
}

export class Router {
  state: RouterState = {};

  constructor(
    private browser: Browser,
    private send: (msg: RelayMsg) => void,
    private extVersion: string,
    private onChange: () => void = () => {},
  ) {}

  hello(): RelayMsg {
    return { type: "hello", ext_version: this.extVersion };
  }

  async handle(msg: RelayMsg): Promise<void> {
    switch (msg.type) {
      case "ping":
        this.send({ type: "pong" });
        return;
      case "list_tabs": {
        let tabs: TabInfo[];
        try {
          tabs = await this.browser.queryTabs();
        } catch (e) {
          this.send({ type: "error", message: `tabs: ${errorMessage(e)}` });
          return;
        }
        this.send({ type: "tabs", tabs });
        return;
      }
      case "attach":
        try {
          await this.attachTab(msg.tab_id);
        } catch (e) {
          this.send({ type: "error", message: `attach: ${errorMessage(e)}` });
        }
        return;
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

  /** Attaches and announces `attached`; on failure cleans up and throws for the caller to report. */
  async attachTab(tabId: number): Promise<void> {
    if (this.state.tabId === tabId) {
      this.send({ type: "attached", tab_id: tabId });
      return;
    }
    await this.detachTab();
    try {
      await this.browser.attach(tabId);
      this.update({ tabId });
      await this.browser.sendCommand({ tabId }, "Target.setAutoAttach", {
        autoAttach: true,
        waitForDebuggerOnStart: false,
        flatten: true,
      });
    } catch (e) {
      if (this.state.tabId === tabId) await this.detachTab();
      throw e;
    }
    this.send({ type: "attached", tab_id: tabId });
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

export function errorMessage(e: unknown): string {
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
