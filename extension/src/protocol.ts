// Mirror of `RelayMsg` in crates/core/src/relay.rs (serde tag = "type", snake_case).
// Keep the two in sync; test/fixtures/relay.json is copied from core's serde tests.

export interface TabInfo {
  id: number;
  url: string;
  title: string;
  active: boolean;
}

export interface CdpError {
  code: number;
  message: string;
}

export type RelayMsg =
  | { type: "hello"; nonce?: string; ext_version: string }
  | { type: "challenge"; nonce: string; proof: string }
  | { type: "auth"; proof: string }
  | { type: "pair"; code: string }
  | { type: "paired"; token: string }
  | { type: "attach"; tab_id: number }
  | { type: "attached"; tab_id: number }
  | { type: "detached"; tab_id?: number; reason: string }
  | { type: "welcome"; mode: string; dashboard_url?: string }
  | { type: "host_status"; daemon: boolean }
  | { type: "error"; message: string }
  | { type: "ping" }
  | { type: "pong" }
  | { type: "detach" }
  | { type: "list_tabs" }
  | { type: "tabs"; tabs: TabInfo[] }
  | { type: "cdp"; session_id?: string; id: number; method: string; params: unknown }
  | { type: "cdp_result"; id: number; result?: unknown; error?: CdpError }
  | { type: "cdp_event"; session_id?: string; method: string; params: unknown };

type Obj = Record<string, unknown>;

function fail(what: string): never {
  throw new Error(`invalid relay message: ${what}`);
}

function str(o: Obj, k: string): string {
  return typeof o[k] === "string" ? (o[k] as string) : fail(`${k} must be a string`);
}

function int(o: Obj, k: string): number {
  return Number.isInteger(o[k]) ? (o[k] as number) : fail(`${k} must be an integer`);
}

function optStr(o: Obj, k: string): string | undefined {
  return o[k] == null ? undefined : str(o, k);
}

function obj(v: unknown, what: string): Obj {
  return v !== null && typeof v === "object" && !Array.isArray(v) ? (v as Obj) : fail(what);
}

function tab(v: unknown): TabInfo {
  const o = obj(v, "tab must be an object");
  return { id: int(o, "id"), url: str(o, "url"), title: str(o, "title"), active: o.active === true };
}

/** Parses one JSON text frame; throws on unknown types or missing fields, like core's serde. */
export function parseMsg(text: string): RelayMsg {
  const o = obj(JSON.parse(text), "frame must be an object");
  switch (o.type) {
    case "hello": {
      const nonce = optStr(o, "nonce");
      return { type: "hello", ...(nonce !== undefined && { nonce }), ext_version: str(o, "ext_version") };
    }
    case "challenge":
      return { type: "challenge", nonce: str(o, "nonce"), proof: str(o, "proof") };
    case "auth":
      return { type: "auth", proof: str(o, "proof") };
    case "pair":
      return { type: "pair", code: str(o, "code") };
    case "paired":
      return { type: "paired", token: str(o, "token") };
    case "attach":
      return { type: "attach", tab_id: int(o, "tab_id") };
    case "attached":
      return { type: "attached", tab_id: int(o, "tab_id") };
    case "detached": {
      const tab_id = o.tab_id == null ? undefined : int(o, "tab_id");
      return { type: "detached", ...(tab_id !== undefined && { tab_id }), reason: str(o, "reason") };
    }
    case "detach":
      return { type: "detach" };
    case "welcome": {
      const dashboard_url = optStr(o, "dashboard_url");
      return { type: "welcome", mode: str(o, "mode"), ...(dashboard_url !== undefined && { dashboard_url }) };
    }
    case "host_status":
      return { type: "host_status", daemon: typeof o.daemon === "boolean" ? o.daemon : fail("daemon must be a boolean") };
    case "error":
      return { type: "error", message: str(o, "message") };
    case "ping":
      return { type: "ping" };
    case "pong":
      return { type: "pong" };
    case "list_tabs":
      return { type: "list_tabs" };
    case "tabs":
      return { type: "tabs", tabs: Array.isArray(o.tabs) ? o.tabs.map(tab) : fail("tabs must be an array") };
    case "cdp": {
      const session_id = optStr(o, "session_id");
      return {
        type: "cdp",
        ...(session_id !== undefined && { session_id }),
        id: int(o, "id"),
        method: str(o, "method"),
        params: o.params ?? null,
      };
    }
    case "cdp_result": {
      const m: RelayMsg = { type: "cdp_result", id: int(o, "id") };
      if (o.result != null) m.result = o.result;
      if (o.error != null) {
        const e = obj(o.error, "error must be an object");
        m.error = { code: int(e, "code"), message: str(e, "message") };
      }
      return m;
    }
    case "cdp_event": {
      const session_id = optStr(o, "session_id");
      return {
        type: "cdp_event",
        ...(session_id !== undefined && { session_id }),
        method: str(o, "method"),
        params: o.params ?? null,
      };
    }
    default:
      return fail(`unknown type ${JSON.stringify(o.type)}`);
  }
}

export function encodeMsg(msg: RelayMsg): string {
  return JSON.stringify(msg);
}
