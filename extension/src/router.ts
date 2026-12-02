// Routes relay messages to the browser and browser events back to the daemon.
// chrome.* lives behind `Browser` and `Store` so this is unit-tested with fakes.
//
// Nothing is served, and nothing is sent but the handshake, until the server on the port
// has proven it holds the paired token (or has just paired with us on this socket): a port
// squatter must not get debugger control, tab lists or page events.

import { ctEq, newNonce, proof } from "./auth";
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
  clearToken(): Promise<void>;
}

export interface RouterState {
  pairCode?: string;
  tabId?: number;
  /** The server on this socket is our daemon. */
  authed?: boolean;
}

/** Per-socket handshake state; a new `hello` starts a new one. */
interface Session {
  /** Our nonce and the token we hold, when we said hello as a paired extension. */
  nonce?: string;
  token?: string;
  /** The daemon sent `pair` on this socket, so a `paired` may follow. */
  pairing: boolean;
  /** The user clicked "Code matches" for this socket's code. */
  confirmed?: boolean;
  /** The issued token, held until the user confirms the code. */
  pendingToken?: string;
}

export class Router {
  state: RouterState = {};
  private session: Session = { pairing: false };

  constructor(
    private browser: Browser,
    private store: Store,
    private rawSend: (msg: RelayMsg) => void,
    private extVersion: string,
    private onChange: () => void = () => {},
  ) {}

  /** The first frame on a new socket; resets the handshake. */
  async hello(): Promise<RelayMsg> {
    const token = await this.store.getToken();
    const nonce = token === undefined ? undefined : newNonce();
    this.session = { nonce, token, pairing: false };
    this.update({ authed: false, pairCode: undefined });
    return { type: "hello", ...(nonce !== undefined && { nonce }), ext_version: this.extVersion };
  }

  /** The user clicked "Code matches" in the popup for `code`, the code it was shown. */
  async confirmPairCode(code: string): Promise<void> {
    const s = this.session;
    if (this.state.pairCode === undefined || code !== this.state.pairCode || s.nonce !== undefined) return;
    s.confirmed = true;
    return this.finishPairing(s);
  }

  /** Stores the token once it was issued and the user confirmed the code, in either order. */
  private async finishPairing(s: Session): Promise<void> {
    if (!s.confirmed || s.pendingToken === undefined) return;
    const token = s.pendingToken;
    s.pendingToken = undefined;
    await this.store.setToken(token);
    if (this.session !== s) return;
    this.update({ pairCode: undefined, authed: true });
    // The ack: the daemon drops a token whose socket closes before it hears from us.
    this.send({ type: "pong" });
  }

  /** User-initiated reset (the daemon was unpaired): the next hello asks to pair again. */
  async forgetPairing(): Promise<void> {
    await this.store.clearToken();
    this.session = { pairing: false };
    this.update({ authed: false });
  }

  async handle(msg: RelayMsg): Promise<void> {
    const s = this.session;
    switch (msg.type) {
      case "pair":
        // Only an unpaired hello invites a pairing.
        if (s.nonce !== undefined || this.state.authed) return;
        s.pairing = true;
        this.update({ pairCode: msg.code });
        return;
      case "paired":
        if (!s.pairing) return;
        s.pairing = false;
        // A port squatter can send `pair` and `paired` itself; only the user, comparing the
        // popup code with the CLI, decides that this server is our daemon.
        s.pendingToken = msg.token;
        return this.finishPairing(s);
      case "challenge":
        return this.answer(s, msg.nonce, msg.proof);
    }
    if (!this.state.authed) return;
    switch (msg.type) {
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

  /** Checks the daemon's proof over our nonce; only then proves ourselves and goes live. */
  private async answer(s: Session, theirs: string, got: string): Promise<void> {
    if (s.nonce === undefined || s.token === undefined || this.state.authed) return;
    const { nonce, token } = s;
    const want = await proof(token, "daemon", nonce, theirs);
    if (this.session !== s) return;
    if (!ctEq(want, got)) {
      // Not our daemon: never answer this socket.
      s.nonce = undefined;
      s.token = undefined;
      console.warn("relay: server failed the challenge; not serving it");
      return;
    }
    const mine = await proof(token, "extension", theirs, nonce);
    if (this.session !== s) return;
    this.update({ authed: true });
    this.rawSend({ type: "auth", proof: mine });
  }

  /** Everything but the handshake goes only to a verified daemon. */
  private send(msg: RelayMsg): void {
    if (this.state.authed) this.rawSend(msg);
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
