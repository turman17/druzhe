// WebSocket client to the daemon with reconnect backoff. Hello is always the first frame.

import { encodeMsg, parseMsg, type RelayMsg } from "./protocol";

export interface SocketLike {
  send(data: string): void;
  close(): void;
}

export interface SocketEvents {
  onOpen(): void;
  onMessage(data: unknown): void;
  onClose(): void;
}

export type ConnStatus = "connecting" | "open" | "closed";

export function backoffMs(attempt: number): number {
  return Math.min(30_000, 500 * 2 ** attempt);
}

export class Connection {
  status: ConnStatus = "closed";
  private socket?: SocketLike;
  private url?: string;
  private attempt = 0;
  private timer?: ReturnType<typeof setTimeout>;

  constructor(
    private createSocket: (url: string, events: SocketEvents) => SocketLike,
    private handlers: {
      hello: () => Promise<RelayMsg>;
      onMessage: (msg: RelayMsg) => void;
      onStatus?: (status: ConnStatus) => void;
    },
  ) {}

  connect(url: string): void {
    this.url = url;
    this.attempt = 0;
    this.open();
  }

  send(msg: RelayMsg): void {
    if (this.status === "open") this.socket?.send(encodeMsg(msg));
  }

  private open(): void {
    clearTimeout(this.timer);
    const old = this.socket;
    this.socket = undefined;
    old?.close();

    const socket: SocketLike = this.createSocket(this.url!, {
      onOpen: async () => {
        this.attempt = 0;
        const hello = await this.handlers.hello();
        if (this.socket !== socket) return;
        this.setStatus("open");
        socket.send(encodeMsg(hello));
      },
      onMessage: (data) => {
        if (this.socket !== socket || typeof data !== "string") return;
        let msg: RelayMsg;
        try {
          msg = parseMsg(data);
        } catch (e) {
          console.warn("relay: dropping frame", e);
          return;
        }
        this.handlers.onMessage(msg);
      },
      onClose: () => {
        if (this.socket !== socket) return;
        this.socket = undefined;
        this.setStatus("closed");
        this.timer = setTimeout(() => this.open(), backoffMs(this.attempt++));
      },
    });
    this.socket = socket;
    this.setStatus("connecting");
  }

  private setStatus(status: ConnStatus): void {
    this.status = status;
    this.handlers.onStatus?.(status);
  }
}
