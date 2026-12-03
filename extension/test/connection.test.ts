import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { RelayMsg } from "../src/protocol";
import { Connection, HOST_NAME, backoffMs, needsSetup, setupKind, type ConnStatus, type PortLike } from "../src/connection";

const NOT_FOUND = "Specified native messaging host not found.";

class FakePort implements PortLike {
  posted: unknown[] = [];
  disconnected = false;
  private msgCbs: ((m: unknown) => void)[] = [];
  private discCbs: (() => void)[] = [];
  constructor(public host: string) {}
  postMessage(m: unknown) {
    this.posted.push(m);
  }
  disconnect() {
    // Like Chrome: our own disconnect() does not fire our onDisconnect.
    this.disconnected = true;
  }
  onMessage = { addListener: (cb: (m: unknown) => void) => void this.msgCbs.push(cb) };
  onDisconnect = { addListener: (cb: () => void) => void this.discCbs.push(cb) };
  /** The host side: send a message to the extension. */
  emit(m: unknown) {
    this.msgCbs.forEach((cb) => cb(m));
  }
  /** The host side: close the port with `error` as chrome.runtime.lastError. */
  drop(error?: string) {
    lastError = error;
    this.discCbs.forEach((cb) => cb());
    lastError = undefined;
  }
}

let ports: FakePort[];
let received: RelayMsg[];
let statuses: ConnStatus[];
let lastError: string | undefined;
let conn: Connection;
const hello: RelayMsg = { type: "hello", ext_version: "0.2.0" };

beforeEach(() => {
  vi.useFakeTimers();
  ports = [];
  received = [];
  statuses = [];
  conn = new Connection(
    (host) => {
      const p = new FakePort(host);
      ports.push(p);
      return p;
    },
    () => lastError,
    {
      hello: () => hello,
      onMessage: (m) => received.push(m),
      onStatus: (s) => statuses.push(s),
    },
  );
});

afterEach(() => {
  vi.useRealTimers();
});

describe("backoffMs", () => {
  it("doubles from 500ms and caps at 30s", () => {
    expect([0, 1, 2, 10].map(backoffMs)).toEqual([500, 1000, 2000, 30000]);
  });
});

describe("needsSetup", () => {
  it("is true for a missing or forbidden host only", () => {
    expect(needsSetup(NOT_FOUND)).toBe(true);
    expect(needsSetup("Access to the specified native messaging host is forbidden.")).toBe(true);
    expect(needsSetup("Native host has exited.")).toBe(false);
    expect(needsSetup(undefined)).toBe(false);
  });
});

describe("setupKind", () => {
  it("tells a missing host from one that does not allow this extension", () => {
    expect(setupKind(NOT_FOUND)).toBe("missing");
    expect(setupKind("Access to the specified native messaging host is forbidden.")).toBe("forbidden");
    expect(setupKind(undefined)).toBe("missing");
  });
});

describe("Connection.nudge", () => {
  it("retries a failed connect now instead of after the backoff", () => {
    conn.connect();
    ports[0].drop(NOT_FOUND);
    expect(ports).toHaveLength(1);
    conn.nudge();
    expect(ports).toHaveLength(2);
    // No flash of "connecting" on the retry.
    expect(statuses).toEqual(["setup"]);
    expect(conn.status).toBe("setup");
  });

  it("leaves an open port alone", () => {
    conn.connect();
    ports[0].emit({ type: "host_status", daemon: false });
    conn.nudge();
    expect(ports).toHaveLength(1);
    expect(ports[0].disconnected).toBe(false);
  });
});

describe("Connection", () => {
  it("connects to the druzhe host and says hello on open", () => {
    conn.connect();
    expect(ports[0].host).toBe(HOST_NAME);
    expect(HOST_NAME).toBe("com.druzhe.bridge");
    expect(ports[0].posted).toEqual([hello]);
    expect(conn.status).toBe("connecting");
  });

  it("goes connected and says hello again when the bridge reaches the daemon", () => {
    conn.connect();
    ports[0].emit({ type: "host_status", daemon: true });
    expect(conn.status).toBe("connected");
    expect(ports[0].posted).toEqual([hello, hello]);
    expect(received).toEqual([]);
  });

  it("shows offline while the bridge has no daemon, and sends nothing but hello", () => {
    conn.connect();
    ports[0].emit({ type: "host_status", daemon: false });
    expect(conn.status).toBe("offline");
    conn.send({ type: "pong" });
    expect(ports[0].posted).toEqual([hello]);
  });

  it("stops sending when the daemon goes away behind the bridge", () => {
    conn.connect();
    ports[0].emit({ type: "host_status", daemon: true });
    ports[0].emit({ type: "host_status", daemon: false });
    conn.send({ type: "pong" });
    expect(ports[0].posted).toEqual([hello, hello]);
    expect(statuses).toEqual(["connected", "offline"]);
  });

  it("validates messages and passes on the rest", () => {
    conn.connect();
    ports[0].emit({ type: "host_status", daemon: true });
    ports[0].emit({ type: "bogus" });
    ports[0].emit("not an object");
    ports[0].emit({ type: "attach", tab_id: 7 });
    expect(received).toEqual([{ type: "attach", tab_id: 7 }]);
    conn.send({ type: "pong" });
    expect(ports[0].posted.at(-1)).toEqual({ type: "pong" });
  });

  it("maps a missing host to setup and keeps retrying without flashing connecting", () => {
    conn.connect();
    ports[0].drop(NOT_FOUND);
    expect(conn.status).toBe("setup");
    vi.advanceTimersByTime(500);
    expect(ports).toHaveLength(2);
    expect(conn.status).toBe("setup");
    ports[1].drop(NOT_FOUND);
    vi.advanceTimersByTime(1000);
    expect(ports).toHaveLength(3);
    // After `druzhe connect` the next attempt finds the host.
    ports[2].emit({ type: "host_status", daemon: true });
    expect(statuses).toEqual(["setup", "connected"]);
  });

  it("maps any other disconnect to offline and reconnects with backoff, reset by a message", () => {
    conn.connect();
    ports[0].drop("Native host has exited.");
    expect(conn.status).toBe("offline");
    vi.advanceTimersByTime(499);
    expect(ports).toHaveLength(1);
    vi.advanceTimersByTime(1);
    expect(ports).toHaveLength(2);
    ports[1].drop();
    vi.advanceTimersByTime(1000);
    expect(ports).toHaveLength(3);
    ports[2].emit({ type: "host_status", daemon: false });
    ports[2].drop();
    vi.advanceTimersByTime(500);
    expect(ports).toHaveLength(4);
  });

  it("keeps Chrome's reason, and reports a new one even when the status stays", () => {
    const FORBIDDEN = "Access to the specified native messaging host is forbidden.";
    conn.connect();
    ports[0].drop(FORBIDDEN);
    expect(conn.status).toBe("setup");
    expect(conn.reason).toBe(FORBIDDEN);
    vi.advanceTimersByTime(500);
    ports[1].drop(NOT_FOUND);
    expect(conn.reason).toBe(NOT_FOUND);
    expect(statuses).toEqual(["setup", "setup"]);
    vi.advanceTimersByTime(1000);
    ports[2].emit({ type: "host_status", daemon: true });
    expect(conn.reason).toBeUndefined();
  });

  it("treats connectNative throwing synchronously like a disconnect and retries", () => {
    let throws = true;
    const c = new Connection(
      (host) => {
        if (throws) throw new Error("Access to the specified native messaging host is forbidden.");
        const p = new FakePort(host);
        ports.push(p);
        return p;
      },
      () => undefined,
      { hello: () => hello, onMessage: () => {}, onStatus: (s) => statuses.push(s) },
    );
    expect(() => c.connect()).not.toThrow();
    expect(c.status).toBe("setup");
    expect(c.reason).toBe("Access to the specified native messaging host is forbidden.");
    throws = false;
    vi.advanceTimersByTime(500);
    expect(ports).toHaveLength(1);
    ports[0].emit({ type: "host_status", daemon: true });
    expect(c.status).toBe("connected");
  });

  it("survives postMessage throwing on a port Chrome already closed", () => {
    const c = new Connection(
      (host) => {
        const p = new FakePort(host);
        p.postMessage = () => {
          throw new Error("Attempting to use a disconnected port object");
        };
        ports.push(p);
        return p;
      },
      () => lastError,
      { hello: () => hello, onMessage: () => {} },
    );
    expect(() => c.connect()).not.toThrow();
    ports[0].drop(NOT_FOUND);
    expect(c.status).toBe("setup");
  });

  it("a manual connect drops the old port with no stray reconnect", () => {
    conn.connect();
    conn.connect();
    expect(ports[0].disconnected).toBe(true);
    ports[0].drop("Native host has exited.");
    vi.advanceTimersByTime(60_000);
    expect(ports).toHaveLength(2);
    expect(conn.status).toBe("connecting");
  });

  it("a manual retry cancels the pending backoff", () => {
    conn.connect();
    ports[0].drop(NOT_FOUND);
    conn.connect();
    expect(conn.status).toBe("connecting");
    vi.advanceTimersByTime(60_000);
    expect(ports).toHaveLength(2);
  });
});
