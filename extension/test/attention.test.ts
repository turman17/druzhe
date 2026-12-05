import { describe, expect, it } from "vitest";
import { indicator } from "../src/approvals";
import { Attentions, notificationText, toastMessage } from "../src/attention";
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
    expect(m.body).toEqual({
      kind: "attention",
      id: 3,
      notice: "captcha",
      site: "shop.test",
      text: "Solve the check on shop.test. Druzhe continues by itself.",
      tabId: 7,
      fix: { label: "Go to tab", req: { kind: "go_to_tab", tabId: 7 } },
    });
    expect(toastMessage("shop.test")).toBe("Druzhe needs you: solve the check on shop.test");
  });

  it("puts an approval first and ignores checks while offline", () => {
    const approval = { id: 4, summary: "click", origin: "https://x.test", reason: "r", keys: [], expiresAt: 1 };
    expect(view({ ...base, attention: [check], approvals: [approval] }).body.kind).toBe("approval");
    expect(view({ ...base, status: "offline", attention: [check] }).body.kind).toBe("offline");
  });
});

const NOTICES = {
  file_access: "Druzhe can't attach files. Turn on 'Allow access to file URLs' for Druzhe.",
  restricted_page: "Chrome doesn't let extensions control this page. Please do this step yourself.",
  allowlist: "Blocked by your allowlist: docs.test.",
  tab_access: "Druzhe wants to use this tab.",
  upload_folder: "Druzhe may only upload files from folders you allow: docs.test.",
};

describe("notices", () => {
  const base: PopupState = { status: "connected", version: "0.4.0", tabs: [], attached: 1, anyTab: false, approvals: [], attention: [], takeover: [] };
  const notice = (kind: keyof typeof NOTICES, id = 5) => ({ id, kind, tabId: 7, site: "docs.test", message: NOTICES[kind] });

  it.each([
    ["file_access", "Open extension settings", { kind: "open_extension_settings" }],
    ["restricted_page", "Done, continue", { kind: "fix_attention", id: 5 }],
    ["allowlist", "Allow this site", { kind: "fix_attention", id: 5 }],
    ["tab_access", "Hand this tab to Druzhe", { kind: "attach_tab", tabId: 7 }],
    ["upload_folder", "Allow this folder", { kind: "fix_attention", id: 5 }],
  ] as const)("%s shows the daemon's message and one fix button", (kind, label, req) => {
    const m = view({ ...base, attention: [notice(kind)] });
    expect(m.pill).toEqual({ tone: "warn", label: "Needs you" });
    expect(m.announce).toBe(`Needs you: ${NOTICES[kind]}`);
    expect(m.body).toEqual({
      kind: "attention",
      id: 5,
      notice: kind,
      site: "docs.test",
      text: NOTICES[kind],
      tabId: 7,
      fix: { label, req },
      decline: { label: "Not now", req: { kind: "decline_attention", id: 5 } },
    });
    expect(notificationText(notice(kind))).toBe(NOTICES[kind]);
  });

  it("a repeat of a kind on a tab replaces it; another tab or kind stacks; clear removes it", () => {
    const a = new Attentions(() => {});
    const m = (id: number, kind: string, tab_id: number) => raise(id, { kind, tab_id, message: "m" });
    expect(a.raise(m(1, "allowlist", 7))).toEqual([]);
    expect(a.raise(m(2, "allowlist", 7))).toEqual([1]);
    a.raise(m(3, "allowlist", 8));
    a.raise(m(4, "tab_access", 7));
    expect(a.list.map((x) => x.id)).toEqual([2, 3, 4]);
    a.clear(2);
    expect(a.list.map((x) => x.id)).toEqual([3, 4]);
  });

  it("an upload_folder notice with no folder to offer has only Not now", () => {
    const text = "Move the file into a folder like ~/Downloads, or add a folder in Settings.";
    const m = view({ ...base, attention: [{ ...notice("upload_folder"), site: "", message: text }] });
    expect(m.body.kind === "attention" && m.body.fix).toBeUndefined();
    expect(m.body.kind === "attention" && m.body.text).toBe(text);
    expect(m.body.kind === "attention" && m.body.decline?.label).toBe("Not now");
  });

  it("a tab_access notice without a tab has no button", () => {
    const m = view({ ...base, attention: [{ ...notice("tab_access"), tabId: null }] });
    expect(m.body.kind === "attention" && m.body.fix).toBeUndefined();
  });
});
