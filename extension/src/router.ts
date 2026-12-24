// Routes relay messages to the browser and browser events back to the daemon.
// chrome.* lives behind `Browser` so this is unit-tested with fakes.
//
// No handshake: Chrome only starts our native host (its allowed_origins pins this extension's id),
// and only the same user can open the daemon socket behind it.
//
// Access: the agent may attach to tabs it opened (owner "agent", kept in the Druzhe tab group), tabs
// the user attached from the popup (owner "user"), or any tab while `anyTab` is on (the daemon's
// setting, pushed in `settings`). Owners outlive a debugger detach and last until the tab closes or
// the user releases it, in the side panel or on the dashboard.

import type { CdpError, RelayMsg, TabInfo } from "./protocol";

export type Owner = "agent" | "user";

export interface Debuggee {
  tabId: number;
  sessionId?: string;
}

export interface Browser {
  /** Every tab, with `group` filled in; the router adds `owner` and `allowed`. */
  queryTabs(): Promise<TabInfo[]>;
  attach(tabId: number): Promise<void>;
  detach(tabId: number): Promise<void>;
  sendCommand(target: Debuggee, method: string, params: unknown): Promise<unknown>;
  createTab(url: string, active: boolean): Promise<{ id: number; windowId: number }>;
  closeTab(tabId: number): Promise<void>;
  activateTab(tabId: number): Promise<void>;
  /** Reloads the extension itself. */
  reload(): void;
  /** The tab groups in a window, or in every window. */
  queryGroups(windowId?: number): Promise<{ id: number; title?: string }[]>;
  /** Adds the tab to `groupId`, or to a new group when it is undefined; returns the group id. */
  groupTab(tabId: number, groupId?: number): Promise<number>;
  styleGroup(groupId: number, title: string, color: "orange"): Promise<void>;
}

export const GROUP_TITLE = "Druzhe";
/** Druzhe's group: `Druzhe`, or `Druzhe · <label>` while the daemon labels it. */
export const isDruzheGroup = (title?: string): boolean =>
  title === GROUP_TITLE || (title?.startsWith(`${GROUP_TITLE} · `) ?? false);
export const NOT_ALLOWED = "tab not allowed: ask the user to attach it in the Druzhe popup, or turn on Any tab";
export const NOT_OWN = "only tabs Druzhe opened can be closed";

export interface RouterState {
  /** Debugger-attached tabs, in attach order; the last one answers messages without a tab_id. */
  attached: number[];
  owners: Map<number, Owner>;
  anyTab: boolean;
}

export class Router {
  state: RouterState = { attached: [], owners: new Map(), anyTab: false };
  /** The title of Druzhe's groups (see `group_label`). */
  private groupTitle = GROUP_TITLE;

  constructor(
    private browser: Browser,
    private send: (msg: RelayMsg) => void,
    private extVersion: string,
    private onChange: () => void = () => {},
  ) {}

  /** `fileAccess`: Chrome's "Allow access to file URLs" for us, once known (uploads need it).
   *  `unpacked`: loaded unpacked, which Chrome never updates. */
  hello(fileAccess?: boolean, unpacked?: boolean): RelayMsg {
    return {
      type: "hello",
      ext_version: this.extVersion,
      ...(fileAccess !== undefined && { file_access: fileAccess }),
      ...(unpacked !== undefined && { unpacked }),
    };
  }

  /** The tab a message without a tab_id means. */
  get lastTab(): number | undefined {
    return this.state.attached.at(-1);
  }

  allowed(tabId: number): boolean {
    return this.state.anyTab || this.state.owners.has(tabId);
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
        this.send({
          type: "tabs",
          tabs: tabs.map((t) => {
            const owner = this.state.owners.get(t.id);
            return { ...t, ...(owner !== undefined && { owner }), allowed: this.allowed(t.id) };
          }),
        });
        return;
      }
      case "attach":
        if (!this.allowed(msg.tab_id)) {
          this.send({ type: "error", message: NOT_ALLOWED });
          return;
        }
        try {
          await this.attachTab(msg.tab_id);
        } catch (e) {
          this.send({ type: "error", message: `attach: ${errorMessage(e)}` });
        }
        return;
      case "detach": {
        const tabId = msg.tab_id ?? this.lastTab;
        if (tabId === undefined) return;
        if (msg.release === true) await this.removeTab(tabId);
        else await this.detachTab(tabId, "daemon");
        return;
      }
      case "open_tab":
        try {
          this.send({ type: "opened", tab_id: await this.openTab(msg.url, msg.active) });
        } catch (e) {
          this.send({ type: "error", message: `open_tab: ${errorMessage(e)}` });
        }
        return;
      case "close_tab":
        if (this.state.owners.get(msg.tab_id) !== "agent") {
          this.send({ type: "error", message: NOT_OWN });
          return;
        }
        try {
          await this.closeTab(msg.tab_id);
        } catch (e) {
          this.send({ type: "error", message: `close_tab: ${errorMessage(e)}` });
        }
        return;
      case "activate_tab":
        if (!this.allowed(msg.tab_id)) {
          this.send({ type: "error", message: NOT_ALLOWED });
          return;
        }
        try {
          await this.browser.activateTab(msg.tab_id);
        } catch (e) {
          this.send({ type: "error", message: `activate_tab: ${errorMessage(e)}` });
        }
        return;
      case "reload":
        this.browser.reload();
        return;
      case "cdp": {
        const { id, method, params, session_id } = msg;
        const tabId = msg.tab_id ?? this.lastTab;
        if (tabId === undefined || !this.state.attached.includes(tabId)) {
          const message = tabId === undefined ? "no tab attached" : `tab ${tabId} is not attached`;
          this.send({ type: "cdp_result", id, error: { code: -32000, message } });
          return;
        }
        const target: Debuggee = { tabId, ...(session_id !== undefined && { sessionId: session_id }) };
        try {
          const result = await this.browser.sendCommand(target, method, params);
          this.send({ type: "cdp_result", id, ...(result != null && { result }) });
        } catch (e) {
          this.send({ type: "cdp_result", id, error: cdpError(e) });
        }
        return;
      }
      case "group_label":
        this.groupTitle = msg.label ? `${GROUP_TITLE} · ${msg.label}` : GROUP_TITLE;
        try {
          for (const g of await this.browser.queryGroups()) {
            if (isDruzheGroup(g.title)) await this.browser.styleGroup(g.id, this.groupTitle, "orange");
          }
        } catch (e) {
          console.warn("group label:", errorMessage(e));
        }
        return;
      default:
        // The rest flow extension -> daemon only.
        return;
    }
  }

  /**
   * Attaches (or re-announces an attached tab, making it the last) and sends `attached`; on failure
   * cleans up and throws for the caller to report. `owner` grants the tab, as the popup does.
   */
  async attachTab(tabId: number, owner?: Owner): Promise<void> {
    await this.debug(tabId);
    if (owner !== undefined && !this.state.owners.has(tabId)) this.setOwner(tabId, owner);
    this.send({ type: "attached", tab_id: tabId });
  }

  /** With a `reason`, tells the daemon; internal detaches (a failed attach, a close) report otherwise. */
  async detachTab(tabId: number, reason?: string): Promise<void> {
    if (!this.state.attached.includes(tabId)) return;
    this.update({ attached: this.state.attached.filter((t) => t !== tabId) });
    try {
      await this.browser.detach(tabId);
    } catch {
      // Already gone (tab closed or detached by the user).
    }
    if (reason !== undefined) this.send({ type: "detached", tab_id: tabId, reason });
  }

  /** The popup's ×: closes an agent tab, or releases a user tab (detaching it if attached). */
  async removeTab(tabId: number): Promise<void> {
    if (this.state.owners.get(tabId) === "agent") return this.closeTab(tabId);
    this.setOwner(tabId, undefined);
    if (!this.allowed(tabId)) await this.detachTab(tabId, "released");
  }

  /** The daemon's "Any tab"; turning it off detaches the tabs that only it allowed. */
  async setAnyTab(anyTab: boolean): Promise<void> {
    if (anyTab === this.state.anyTab) return;
    this.update({ anyTab });
    for (const tabId of this.state.attached) {
      if (!this.allowed(tabId)) await this.detachTab(tabId, "policy");
    }
  }

  onEvent(source: { tabId?: number; sessionId?: string }, method: string, params: unknown): void {
    const { tabId, sessionId } = source;
    if (tabId === undefined || !this.state.attached.includes(tabId)) return;
    this.send({ type: "cdp_event", tab_id: tabId, ...(sessionId !== undefined && { session_id: sessionId }), method, params: params ?? null });
  }

  onDetach(source: { tabId?: number }, reason: string): void {
    const { tabId } = source;
    if (tabId === undefined || !this.state.attached.includes(tabId)) return;
    this.update({ attached: this.state.attached.filter((t) => t !== tabId) });
    this.send({ type: "detached", tab_id: tabId, reason });
  }

  /** chrome.tabs.onRemoved: a closed tab's grant goes with it. */
  onTabRemoved(tabId: number): void {
    if (this.state.owners.has(tabId)) this.setOwner(tabId, undefined);
  }

  private async openTab(url: string, active: boolean): Promise<number> {
    const tab = await this.browser.createTab(url, active);
    this.setOwner(tab.id, "agent");
    const group = (await this.browser.queryGroups(tab.windowId)).find((g) => isDruzheGroup(g.title));
    const groupId = await this.browser.groupTab(tab.id, group?.id);
    if (group === undefined) await this.browser.styleGroup(groupId, this.groupTitle, "orange");
    await this.debug(tab.id);
    return tab.id;
  }

  private async closeTab(tabId: number): Promise<void> {
    await this.detachTab(tabId);
    await this.browser.closeTab(tabId);
    this.setOwner(tabId, undefined);
    this.send({ type: "detached", tab_id: tabId, reason: "closed" });
  }

  /** Attaches the debugger with flat auto-attach and makes the tab the last one. */
  private async debug(tabId: number): Promise<void> {
    const others = this.state.attached.filter((t) => t !== tabId);
    if (others.length < this.state.attached.length) {
      this.update({ attached: [...others, tabId] });
      return;
    }
    try {
      await this.browser.attach(tabId);
      this.update({ attached: [...others, tabId] });
      await this.browser.sendCommand({ tabId }, "Target.setAutoAttach", {
        autoAttach: true,
        waitForDebuggerOnStart: false,
        flatten: true,
      });
    } catch (e) {
      await this.detachTab(tabId);
      throw e;
    }
  }

  private setOwner(tabId: number, owner: Owner | undefined): void {
    const owners = new Map(this.state.owners);
    if (owner === undefined) owners.delete(tabId);
    else owners.set(tabId, owner);
    this.update({ owners });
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
