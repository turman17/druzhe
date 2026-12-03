import { describe, expect, it } from "vitest";
import fixtures from "./fixtures/relay.json";
import { Approvals, approvalKey, indicator, rememberFor } from "../src/approvals";
import { parseObj, type RelayMsg } from "../src/protocol";
import { sendingView, view, type PopupState } from "../src/view";

const ask = (id: number, extra: Partial<Extract<RelayMsg, { type: "confirm_ask" }>> = {}): Extract<RelayMsg, { type: "confirm_ask" }> => ({
  type: "confirm_ask",
  id,
  summary: `click "Publish ${id}"`,
  origin: "https://x.test",
  reason: "publishes",
  expires_at: 2_000,
  ...extra,
});

function setup() {
  const sent: RelayMsg[] = [];
  let changes = 0;
  const a = new Approvals((m) => sent.push(m), () => changes++);
  return { a, sent, changes: () => changes };
}

describe("Approvals", () => {
  it("queues asks in arrival order and ignores a repeated id", () => {
    const { a, changes } = setup();
    a.ask(ask(1, { keys: ["{{profile.email}}"] }));
    a.ask(ask(2));
    a.ask(ask(1));
    expect(a.list.map((p) => p.id)).toEqual([1, 2]);
    expect(a.list[0]).toEqual({ id: 1, summary: 'click "Publish 1"', origin: "https://x.test", reason: "publishes", keys: ["{{profile.email}}"], expiresAt: 2_000 });
    expect(a.list[1].keys).toEqual([]);
    expect(changes()).toBe(2);
  });

  it("sends an answer once and drops the request", () => {
    const { a, sent } = setup();
    a.ask(ask(1));
    expect(a.answer(1, true)).toBe(true);
    expect(a.answer(1, false)).toBe(false);
    expect(sent).toEqual([{ type: "confirm_answer", id: 1, approve: true }]);
    expect(a.list).toEqual([]);
  });

  it("carries remember in the answer only when given", () => {
    const { a, sent } = setup();
    a.ask(ask(1));
    a.ask(ask(2));
    a.answer(1, true, "allow");
    a.answer(2, false, "ask");
    expect(sent).toEqual([
      { type: "confirm_answer", id: 1, approve: true, remember: "allow" },
      { type: "confirm_answer", id: 2, approve: false, remember: "ask" },
    ]);
  });

  it("never answers an id it was not asked", () => {
    const { a, sent } = setup();
    a.ask(ask(1));
    expect(a.answer(7, true)).toBe(false);
    expect(sent).toEqual([]);
    expect(a.list).toHaveLength(1);
  });

  it("a cancel clears the request so a late answer sends nothing", () => {
    const { a, sent, changes } = setup();
    a.ask(ask(1));
    a.ask(ask(2));
    a.cancel(1);
    expect(a.list.map((p) => p.id)).toEqual([2]);
    expect(changes()).toBe(3);
    expect(a.answer(1, true)).toBe(false);
    a.cancel(9);
    expect(changes()).toBe(3);
    expect(sent).toEqual([]);
  });

  it("clear drops everything without answering", () => {
    const { a, sent } = setup();
    a.ask(ask(1));
    a.ask(ask(2));
    a.clear();
    expect(a.list).toEqual([]);
    expect(sent).toEqual([]);
  });
});

describe("rememberFor", () => {
  it("always allow only counts with Approve, always ask with either", () => {
    expect(rememberFor("allow", true)).toBe("allow");
    expect(rememberFor("allow", false)).toBeUndefined();
    expect(rememberFor("ask", true)).toBe("ask");
    expect(rememberFor("ask", false)).toBe("ask");
    expect(rememberFor(undefined, true)).toBeUndefined();
  });
});

describe("indicator", () => {
  it("shows the attention icon and a badge count while approvals wait", () => {
    expect(indicator(0, 0)).toEqual({ icon: "idle", badge: "" });
    expect(indicator(0, 2)).toEqual({ icon: "active", badge: "" });
    expect(indicator(1, 0)).toEqual({ icon: "attention", badge: "1" });
    expect(indicator(3, 1)).toEqual({ icon: "attention", badge: "3" });
  });
});

describe("approvalKey", () => {
  it("Enter denies, Cmd/Ctrl+Enter approves, other keys do nothing", () => {
    expect(approvalKey({ key: "Enter", metaKey: false, ctrlKey: false })).toBe("deny");
    expect(approvalKey({ key: "Enter", metaKey: true, ctrlKey: false })).toBe("approve");
    expect(approvalKey({ key: "Enter", metaKey: false, ctrlKey: true })).toBe("approve");
    expect(approvalKey({ key: "a", metaKey: true, ctrlKey: false })).toBeUndefined();
    expect(approvalKey({ key: "Escape", metaKey: false, ctrlKey: false })).toBeUndefined();
  });
});

describe("view with approvals", () => {
  const base: PopupState = { status: "connected", version: "0.2.0", tabs: [], attached: 1, anyTab: false, approvals: [], attention: [], takeover: [] };
  const pending = (id: number, keys: string[] = []) => ({ id, summary: `click "Publish ${id}"`, origin: "https://x.test", reason: "publishes", keys, expiresAt: 2_000 });

  it("shows the first pending approval with Deny as the default", () => {
    const m = view({ ...base, approvals: [pending(4, ["{{profile.email}}"])] });
    expect(m.pill).toEqual({ tone: "warn", label: "Needs approval" });
    expect(m.announce).toBe('Needs approval: click "Publish 4"');
    expect(m.body).toEqual({
      kind: "approval",
      id: 4,
      summary: 'click "Publish 4"',
      origin: "https://x.test",
      reason: "publishes",
      keys: ["{{profile.email}}"],
      site: "x.test",
      focus: "deny",
    });
  });

  it("shows 1 of N when several wait", () => {
    const m = view({ ...base, approvals: [pending(4), pending(5), pending(6)] });
    expect(m.body).toMatchObject({ kind: "approval", id: 4, position: "1 of 3" });
  });

  it("names the site for the remember options and shows the reason as is", () => {
    const m = view({ ...base, approvals: [{ ...pending(4), origin: "https://editor.test:8080", reason: "publishes · last time sent POST /publish" }] });
    expect(m.body).toMatchObject({ site: "editor.test:8080", reason: "publishes · last time sent POST /publish" });
  });

  it("shows what the held request will send, from the relay frame through to the card", () => {
    const frame = fixtures.find((f) => f.type === "confirm_ask" && "sending" in f);
    const { a } = setup();
    a.ask(parseObj(frame) as Extract<RelayMsg, { type: "confirm_ask" }>);
    expect(view({ ...base, approvals: [...a.list] }).body).toMatchObject({
      kind: "approval",
      sending: { target: "POST x.test/editor/publish", fields: [["title", "Hello"], ["tags", "Hiking, Weather"]], more: false },
    });
  });

  it("shows a cut-off request and one without fields", () => {
    expect(sendingView({ method: "POST", url: "https://x.test/a?q=1", truncated: true })).toEqual({ target: "POST x.test/a", fields: [], more: true });
    expect(sendingView({ method: "PUT", url: "not a url", truncated: false }).target).toBe("PUT not a url");
  });

  it("leaves the preview out when the action sends nothing it can show", () => {
    expect(view({ ...base, approvals: [pending(4)] }).body).not.toHaveProperty("sending");
  });

  it("goes back to the status when nothing waits", () => {
    expect(view(base).body.kind).toBe("connected");
  });

  it("ignores approvals while not connected", () => {
    expect(view({ ...base, status: "offline", approvals: [pending(4)] }).body.kind).toBe("offline");
  });
});
