import { describe, expect, it } from "vitest";
import { indicator } from "../src/approvals";
import { Attentions, toastMessage } from "../src/attention";
import type { RelayMsg } from "../src/protocol";
import { view, type PopupState } from "../src/view";

const raise = (id: number, extra: Partial<Extract<RelayMsg, { type: "attention" }>> = {}): Extract<RelayMsg, { type: "attention" }> => ({
  type: "attention",
  id,
  kind: "captcha",
  tab_id: 7,
  site: "shop.test",
  message: "Solve the check",
  ...extra,
});

describe("Attentions", () => {
  it("raises once per id and clears by id", () => {
    let changes = 0;
    const a = new Attentions(() => changes++);
    a.raise(raise(1));
    a.raise(raise(1));
    a.raise(raise(2, { tab_id: null }));
    expect(a.list.map((x) => [x.id, x.tabId])).toEqual([[1, 7], [2, null]]);
    expect(changes).toBe(2);
    a.clear(9);
    a.clear(1);
    expect(a.list.map((x) => x.id)).toEqual([2]);
    expect(changes).toBe(3);
  });

  it("drops everything on link loss, once", () => {
    let changes = 0;
    const a = new Attentions(() => changes++);
    a.clearAll();
    a.raise(raise(1));
    a.clearAll();
    a.clearAll();
    expect(a.list).toEqual([]);
    expect(changes).toBe(2);
  });
});

describe("indicator with human checks", () => {
  it("shows ! for a check, and approvals take the count", () => {
    expect(indicator(0, 0, 1)).toEqual({ icon: "attention", badge: "!" });
    expect(indicator(2, 0, 1)).toEqual({ icon: "attention", badge: "2" });
  });
});

describe("view with a human check", () => {
  const base: PopupState = { status: "connected", version: "0.2.0", tabs: [], attached: 1, anyTab: false, approvals: [], attention: [], takeover: [] };
  const check = { id: 3, kind: "captcha", tabId: 7, site: "shop.test", message: "Solve the check" };

  it("shows Needs you with the tab to go to", () => {
    const m = view({ ...base, attention: [check] });
    expect(m.pill).toEqual({ tone: "warn", label: "Needs you" });
    expect(m.body).toEqual({ kind: "attention", id: 3, site: "shop.test", message: "Solve the check", tabId: 7 });
    expect(toastMessage("shop.test")).toBe("Druzhe needs you: solve the check on shop.test");
  });

  it("puts an approval first and ignores checks while offline", () => {
    const approval = { id: 4, summary: "click", origin: "https://x.test", reason: "r", keys: [], expiresAt: 1 };
    expect(view({ ...base, attention: [check], approvals: [approval] }).body.kind).toBe("approval");
    expect(view({ ...base, status: "offline", attention: [check] }).body.kind).toBe("offline");
  });
});
