// Native messaging port to the bagent bridge, with reconnect backoff. Chrome starts the host from the
// manifest `bagent setup` writes; the bridge reports whether the daemon behind it is up.

import { parseObj, type RelayMsg } from "./protocol";

export const HOST_NAME = "com.druzhe.bridge";

/** The parts of chrome.runtime.Port we use. */
export interface PortLike {
  postMessage(msg: unknown): void;
  disconnect(): void;
  onMessage: { addListener(cb: (msg: unknown) => void): void };
  onDisconnect: { addListener(cb: () => void): void };
}

/**
 * - `connecting`: the port is open, the bridge has not reported yet.
 * - `setup`: Chrome has no (usable) host manifest; `bagent setup` fixes it.
 * - `offline`: no daemon behind the bridge, or the host exited and we are waiting to reconnect.
 * - `connected`: the bridge is linked to the daemon.
 */
export type ConnStatus = "connecting" | "setup" | "offline" | "connected";

export function backoffMs(attempt: number): number {
  return Math.min(30_000, 500 * 2 ** attempt);
}

// "Specified native messaging host not found." and, for a manifest without our id in
// allowed_origins, "Access to the specified native messaging host is forbidden."
export function needsSetup(lastError: string | undefined): boolean {
  return lastError !== undefined && /native messaging host (is )?(not found|forbidden)/i.test(lastError);
}

export class Connection {
  status: ConnStatus = "connecting";
  private port?: PortLike;
  private attempt = 0;
  private timer?: ReturnType<typeof setTimeout>;

  constructor(
    private connectNative: (host: string) => PortLike,
    /** chrome.runtime.lastError's message, read inside onDisconnect. */
    private lastError: () => string | undefined,
    private handlers: {
      hello: () => RelayMsg;
      onMessage: (msg: RelayMsg) => void;
      onStatus?: (status: ConnStatus) => void;
    },
  ) {}

  /** Opens a fresh port now, resetting the backoff. */
  connect(): void {
    this.attempt = 0;
    this.open(true);
  }

  /** Only reaches the daemon while connected; the bridge has nowhere to put it otherwise. */
  send(msg: RelayMsg): void {
    if (this.status === "connected") this.port?.postMessage(msg);
  }

  /** Retries keep showing the last outcome rather than flashing `connecting` on every attempt. */
  private open(announce: boolean): void {
    clearTimeout(this.timer);
    const old = this.port;
    this.port = undefined;
    old?.disconnect();

    const port = this.connectNative(HOST_NAME);
    this.port = port;
    port.onMessage.addListener((data) => {
      if (this.port !== port) return;
      let msg: RelayMsg;
      try {
        msg = parseObj(data);
      } catch (e) {
        console.warn("relay: dropping message", e);
        return;
      }
      this.attempt = 0;
      if (msg.type === "host_status") {
        this.setStatus(msg.daemon ? "connected" : "offline");
        if (msg.daemon) port.postMessage(this.handlers.hello());
        return;
      }
      this.handlers.onMessage(msg);
    });
    port.onDisconnect.addListener(() => {
      // Read lastError even for a stale port, or Chrome logs it as unchecked.
      const error = this.lastError();
      if (this.port !== port) return;
      this.port = undefined;
      this.setStatus(needsSetup(error) ? "setup" : "offline");
      this.timer = setTimeout(() => this.open(false), backoffMs(this.attempt++));
    });
    if (announce) this.setStatus("connecting");
    port.postMessage(this.handlers.hello());
  }

  private setStatus(status: ConnStatus): void {
    if (status === this.status) return;
    this.status = status;
    this.handlers.onStatus?.(status);
  }
}
