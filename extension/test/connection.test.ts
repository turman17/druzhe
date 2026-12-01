import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { RelayMsg } from "../src/protocol";
import { Connection, backoffMs, type SocketEvents, type SocketLike } from "../src/connection";

class FakeSocket implements SocketLike {
  sent: string[] = [];
  closed = false;
  constructor(
    public url: string,
    public ev: SocketEvents,
  ) {}
  send(data: string) {
    this.sent.push(data);
  }
  close() {
    this.closed = true;
    this.ev.onClose();
  }
}

let sockets: FakeSocket[];
let received: RelayMsg[];
let conn: Connection;
const hello: RelayMsg = { type: "hello", ext_version: "0.1.0" };

beforeEach(() => {
  vi.useFakeTimers();
  sockets = [];
  received = [];
  conn = new Connection(
    (url, ev) => {
      const s = new FakeSocket(url, ev);
      sockets.push(s);
      return s;
    },
    {
      hello: async () => hello,
      onMessage: (m) => {
        received.push(m);
      },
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

describe("Connection", () => {
  it("sends hello first once open", async () => {
    conn.connect("ws://127.0.0.1:47321/extension");
    expect(sockets[0].url).toBe("ws://127.0.0.1:47321/extension");
    expect(conn.status).toBe("connecting");
    sockets[0].ev.onOpen();
    await vi.runAllTicks();
    expect(sockets[0].sent).toEqual([JSON.stringify(hello)]);
    expect(conn.status).toBe("open");
  });

  it("parses incoming frames and skips malformed ones", () => {
    conn.connect("ws://x/extension");
    sockets[0].ev.onMessage('{"type":"bogus"}');
    sockets[0].ev.onMessage('{"type":"attach","tab_id":7}');
    expect(received).toEqual([{ type: "attach", tab_id: 7 }]);
  });

  it("reconnects with growing backoff, reset after a successful open", async () => {
    conn.connect("ws://x/extension");
    sockets[0].ev.onClose();
    expect(conn.status).toBe("closed");
    vi.advanceTimersByTime(499);
    expect(sockets).toHaveLength(1);
    vi.advanceTimersByTime(1);
    expect(sockets).toHaveLength(2);
    sockets[1].ev.onClose();
    vi.advanceTimersByTime(1000);
    expect(sockets).toHaveLength(3);
    sockets[2].ev.onOpen();
    sockets[2].ev.onClose();
    vi.advanceTimersByTime(500);
    expect(sockets).toHaveLength(4);
  });

  it("drops sends while not open", () => {
    conn.connect("ws://x/extension");
    conn.send(hello);
    expect(sockets[0].sent).toEqual([]);
  });

  it("connecting to a new url closes the old socket without a stray reconnect", () => {
    conn.connect("ws://127.0.0.1:1/extension");
    conn.connect("ws://127.0.0.1:2/extension");
    expect(sockets[0].closed).toBe(true);
    vi.advanceTimersByTime(60000);
    expect(sockets.map((s) => s.url)).toEqual(["ws://127.0.0.1:1/extension", "ws://127.0.0.1:2/extension"]);
  });
});
