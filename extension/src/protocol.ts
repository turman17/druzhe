// Mirror of `RelayMsg` in crates/core/src/relay.rs (serde tag = "type", snake_case).
// Keep the two in sync; test/fixtures/relay.json is copied from core's serde tests.

export interface TabInfo {
  id: number;
  url: string;
  title: string;
  active: boolean;
  /** "agent" (opened by open_tab) or "user" (attached from the popup). */
  owner?: "agent" | "user";
  /** The agent may attach to it: its own, user-attached, or any tab allowed. */
  allowed?: boolean;
  /** In the Druzhe tab group. */
  group?: boolean;
}

/** One coding agent as the daemon's `status` reports it. */
export interface AgentStatus {
  name: string;
  present: boolean;
  /** The `druzhe` MCP server is registered; absent for an agent that gets only the skill. */
  mcp?: boolean;
  /** The Druzhe skill is installed; absent for an agent that gets no skill. */
  skill?: boolean;
}

export interface CdpError {
  code: number;
  message: string;
}

export type RelayMsg =
  | { type: "hello"; ext_version: string; file_access?: boolean; unpacked?: boolean }
  | { type: "file_access"; allowed: boolean }
  | { type: "attach"; tab_id: number }
  | { type: "attached"; tab_id: number }
  | { type: "detached"; tab_id?: number; reason: string }
  | { type: "welcome"; mode: string; dashboard_url?: string }
  | { type: "host_status"; daemon: boolean }
  | { type: "error"; message: string }
  | {
      type: "confirm_ask";
      id: number;
      summary: string;
      origin: string;
      reason: string;
      keys?: string[];
      expires_at: number;
      sending?: Sending;
    }
  | { type: "confirm_cancel"; id: number }
  | { type: "confirm_answer"; id: number; approve: boolean; remember?: "allow" | "ask" }
  | { type: "attention"; id: number; kind: string; tab_id: number | null; site: string; message: string }
  | { type: "attention_clear"; id: number }
  | { type: "attention_fix"; id: number }
  | { type: "attention_decline"; id: number }
  | { type: "run_step"; task_id: string; summary: string; status: string; tab_id: number | null; ts_ms: number }
  | {
      type: "run_recap";
      task_id: string;
      title: string;
      steps: number;
      wall_ms: number;
      tokens?: number;
      cost_usd?: number;
      flow?: string;
      gif?: string;
    }
  | { type: "takeover"; tab_id: number; on: boolean }
  /** The task the side panel shows; none: every task. */
  | { type: "stop"; task_id?: string }
  | { type: "status_ask" }
  | { type: "status"; version: string; agents: AgentStatus[] }
  /** Daemon -> extension on every link and change; read only (the dashboard edits settings). */
  | { type: "settings"; approvals_mode: string; any_tab: boolean }
  /** The gear: the daemon answers with `dashboard`, serving one first if none runs. */
  | { type: "dashboard_open" }
  | { type: "dashboard"; url?: string; error?: string }
  /** Daemon -> extension on every link and change: versions, and an update the user started. */
  | { type: "update"; current: string; latest?: string; url?: string; progress?: string; error?: string }
  /** The Update button. */
  | { type: "update_run" }
  | { type: "ping" }
  | { type: "pong" }
  /** `release`: the user took the tab back on the dashboard; drop its grant too. */
  | { type: "detach"; tab_id?: number; release?: boolean }
  | { type: "open_tab"; url: string; active: boolean }
  | { type: "opened"; tab_id: number }
  | { type: "close_tab"; tab_id: number }
  | { type: "activate_tab"; tab_id: number }
  /** Daemon -> extension: reload the extension (an unpacked one then runs a rebuilt dist). */
  | { type: "reload" }
  | { type: "policy"; any_tab: boolean }
  /** Daemon -> extension: label the Druzhe group `Druzhe · <label>`, or plain `Druzhe`. */
  | { type: "group_label"; label?: string }
  | { type: "list_tabs" }
  | { type: "tabs"; tabs: TabInfo[] }
  | { type: "cdp"; tab_id?: number; session_id?: string; id: number; method: string; params: unknown }
  | { type: "cdp_result"; id: number; result?: unknown; error?: CdpError }
  | { type: "cdp_event"; tab_id?: number; session_id?: string; method: string; params: unknown };

/** A held request the user is asked about: page data, shown as text only. */
export interface Sending {
  method: string;
  url: string;
  fields?: { name: string; value: string }[];
  truncated: boolean;
}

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

function optInt(o: Obj, k: string): number | undefined {
  return o[k] == null ? undefined : int(o, k);
}

function optStr(o: Obj, k: string): string | undefined {
  return o[k] == null ? undefined : str(o, k);
}

function sending(v: unknown): Sending {
  const o = obj(v, "sending must be an object");
  const fields = o.fields == null ? undefined : Array.isArray(o.fields)
    ? o.fields.map((f) => {
        const x = obj(f, "field must be an object");
        return { name: str(x, "name"), value: str(x, "value") };
      })
    : fail("fields must be an array");
  return {
    method: str(o, "method"),
    url: str(o, "url"),
    ...(fields !== undefined && fields.length > 0 && { fields }),
    truncated: o.truncated === true,
  };
}

function obj(v: unknown, what: string): Obj {
  return v !== null && typeof v === "object" && !Array.isArray(v) ? (v as Obj) : fail(what);
}

function optBool(o: Obj, k: string): boolean | undefined {
  return o[k] == null ? undefined : typeof o[k] === "boolean" ? (o[k] as boolean) : fail(`${k} must be a boolean`);
}

function agent(v: unknown): AgentStatus {
  const o = obj(v, "agent must be an object");
  const mcp = optBool(o, "mcp");
  const skill = optBool(o, "skill");
  return {
    name: str(o, "name"),
    present: typeof o.present === "boolean" ? o.present : fail("present must be a boolean"),
    ...(mcp !== undefined && { mcp }),
    ...(skill !== undefined && { skill }),
  };
}

function tab(v: unknown): TabInfo {
  const o = obj(v, "tab must be an object");
  const owner = o.owner == null ? undefined : o.owner === "agent" || o.owner === "user" ? o.owner : fail("owner must be agent or user");
  return {
    id: int(o, "id"),
    url: str(o, "url"),
    title: str(o, "title"),
    active: o.active === true,
    ...(owner !== undefined && { owner }),
    ...(typeof o.allowed === "boolean" && { allowed: o.allowed }),
    ...(typeof o.group === "boolean" && { group: o.group }),
  };
}

/** Parses one JSON text frame; throws on unknown types or missing fields, like core's serde. */
export function parseMsg(text: string): RelayMsg {
  return parseObj(JSON.parse(text));
}

/** Validates an already-decoded message, such as one from a native messaging port. */
export function parseObj(value: unknown): RelayMsg {
  const o = obj(value, "frame must be an object");
  switch (o.type) {
    case "hello": {
      const file_access = optBool(o, "file_access");
      const unpacked = optBool(o, "unpacked");
      return {
        type: "hello",
        ext_version: str(o, "ext_version"),
        ...(file_access !== undefined && { file_access }),
        ...(unpacked !== undefined && { unpacked }),
      };
    }
    case "file_access":
      return { type: "file_access", allowed: typeof o.allowed === "boolean" ? o.allowed : fail("allowed must be a boolean") };
    case "attach":
      return { type: "attach", tab_id: int(o, "tab_id") };
    case "attached":
      return { type: "attached", tab_id: int(o, "tab_id") };
    case "detached": {
      const tab_id = o.tab_id == null ? undefined : int(o, "tab_id");
      return { type: "detached", ...(tab_id !== undefined && { tab_id }), reason: str(o, "reason") };
    }
    case "detach": {
      const tab_id = optInt(o, "tab_id");
      const release = optBool(o, "release");
      return { type: "detach", ...(tab_id !== undefined && { tab_id }), ...(release === true && { release }) };
    }
    case "open_tab":
      return { type: "open_tab", url: str(o, "url"), active: o.active === true };
    case "opened":
      return { type: "opened", tab_id: int(o, "tab_id") };
    case "close_tab":
      return { type: "close_tab", tab_id: int(o, "tab_id") };
    case "activate_tab":
      return { type: "activate_tab", tab_id: int(o, "tab_id") };
    case "reload":
      return { type: "reload" };
    case "group_label": {
      const label = optStr(o, "label");
      return { type: "group_label", ...(label !== undefined && { label }) };
    }
    case "policy":
      return { type: "policy", any_tab: typeof o.any_tab === "boolean" ? o.any_tab : fail("any_tab must be a boolean") };
    case "welcome": {
      const dashboard_url = optStr(o, "dashboard_url");
      return { type: "welcome", mode: str(o, "mode"), ...(dashboard_url !== undefined && { dashboard_url }) };
    }
    case "host_status":
      return { type: "host_status", daemon: typeof o.daemon === "boolean" ? o.daemon : fail("daemon must be a boolean") };
    case "error":
      return { type: "error", message: str(o, "message") };
    case "confirm_ask": {
      const keys = o.keys == null ? undefined : Array.isArray(o.keys) && o.keys.every((k) => typeof k === "string") ? (o.keys as string[]) : fail("keys must be strings");
      return {
        type: "confirm_ask",
        id: int(o, "id"),
        summary: str(o, "summary"),
        origin: str(o, "origin"),
        reason: str(o, "reason"),
        ...(keys !== undefined && keys.length > 0 && { keys }),
        expires_at: int(o, "expires_at"),
        ...(o.sending != null && { sending: sending(o.sending) }),
      };
    }
    case "confirm_cancel":
      return { type: "confirm_cancel", id: int(o, "id") };
    case "confirm_answer":
    {
      const remember = o.remember == null ? undefined : o.remember === "allow" || o.remember === "ask" ? o.remember : fail("remember must be allow or ask");
      return {
        type: "confirm_answer",
        id: int(o, "id"),
        approve: typeof o.approve === "boolean" ? o.approve : fail("approve must be a boolean"),
        ...(remember !== undefined && { remember }),
      };
    }
    case "attention":
      return {
        type: "attention",
        id: int(o, "id"),
        kind: str(o, "kind"),
        tab_id: o.tab_id == null ? null : int(o, "tab_id"),
        site: str(o, "site"),
        message: str(o, "message"),
      };
    case "attention_clear":
      return { type: "attention_clear", id: int(o, "id") };
    case "attention_fix":
      return { type: "attention_fix", id: int(o, "id") };
    case "attention_decline":
      return { type: "attention_decline", id: int(o, "id") };
    case "run_step":
      return {
        type: "run_step",
        task_id: str(o, "task_id"),
        summary: str(o, "summary"),
        status: str(o, "status"),
        tab_id: o.tab_id == null ? null : int(o, "tab_id"),
        ts_ms: int(o, "ts_ms"),
      };
    case "run_recap": {
      const tokens = optInt(o, "tokens");
      const cost = o.cost_usd == null ? undefined : typeof o.cost_usd === "number" ? o.cost_usd : fail("cost_usd must be a number");
      const flow = optStr(o, "flow");
      const gif = optStr(o, "gif");
      return {
        type: "run_recap",
        task_id: str(o, "task_id"),
        title: str(o, "title"),
        steps: int(o, "steps"),
        wall_ms: int(o, "wall_ms"),
        ...(tokens !== undefined && { tokens }),
        ...(cost !== undefined && { cost_usd: cost }),
        ...(flow !== undefined && { flow }),
        ...(gif !== undefined && { gif }),
      };
    }
    case "takeover":
      return { type: "takeover", tab_id: int(o, "tab_id"), on: typeof o.on === "boolean" ? o.on : fail("on must be a boolean") };
    case "stop":
      return { type: "stop" };
    case "status_ask":
      return { type: "status_ask" };
    case "status":
      return { type: "status", version: str(o, "version"), agents: Array.isArray(o.agents) ? o.agents.map(agent) : fail("agents must be an array") };
    case "settings":
      return {
        type: "settings",
        approvals_mode: str(o, "approvals_mode"),
        any_tab: typeof o.any_tab === "boolean" ? o.any_tab : fail("any_tab must be a boolean"),
      };
    case "dashboard_open":
      return { type: "dashboard_open" };
    case "update": {
      const latest = optStr(o, "latest");
      const url = optStr(o, "url");
      const progress = optStr(o, "progress");
      const error = optStr(o, "error");
      return {
        type: "update",
        current: str(o, "current"),
        ...(latest !== undefined && { latest }),
        ...(url !== undefined && { url }),
        ...(progress !== undefined && { progress }),
        ...(error !== undefined && { error }),
      };
    }
    case "update_run":
      return { type: "update_run" };
    case "dashboard": {
      const url = optStr(o, "url");
      const error = optStr(o, "error");
      return { type: "dashboard", ...(url !== undefined && { url }), ...(error !== undefined && { error }) };
    }
    case "ping":
      return { type: "ping" };
    case "pong":
      return { type: "pong" };
    case "list_tabs":
      return { type: "list_tabs" };
    case "tabs":
      return { type: "tabs", tabs: Array.isArray(o.tabs) ? o.tabs.map(tab) : fail("tabs must be an array") };
    case "cdp": {
      const tab_id = optInt(o, "tab_id");
      const session_id = optStr(o, "session_id");
      return {
        type: "cdp",
        ...(tab_id !== undefined && { tab_id }),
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
      const tab_id = optInt(o, "tab_id");
      const session_id = optStr(o, "session_id");
      return {
        type: "cdp_event",
        ...(tab_id !== undefined && { tab_id }),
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
