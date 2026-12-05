// @vitest-environment happy-dom
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { PopupRequest } from "../src/background";
import { Requests } from "../src/dom";
import { view, type Body, type PopupState } from "../src/view";

const base: PopupState = { status: "connected", version: "0.4.0", tabs: [], attached: 1, anyTab: false, approvals: [], attention: [], takeover: [] };
const sent: PopupRequest[] = [];

beforeEach(() => {
  sent.length = 0;
  document.body.innerHTML = '<main id="body"></main>';
  (globalThis as unknown as { chrome: unknown }).chrome = {
    runtime: {
      onMessage: { addListener: () => {} },
      sendMessage: vi.fn(async (req: PopupRequest) => {
        sent.push(req);
        return base;
      }),
    },
    tabs: { query: async () => [] },
  };
});

function card(kind: string, message: string): HTMLElement {
  const m = view({ ...base, attention: [{ id: 5, kind, tabId: 7, site: "docs.test", message }] });
  const main = document.getElementById("body")!;
  main.replaceChildren(...new Requests(() => {}).alert(m.body as Exclude<Body, { kind: "connected" }>));
  return main;
}

describe("notice cards", () => {
  it.each([
    ["file_access", "Druzhe can't attach files. Turn on 'Allow access to file URLs' for Druzhe.", "Open extension settings", { kind: "open_extension_settings" }],
    ["restricted_page", "Chrome doesn't let extensions control this page. Please do this step yourself.", "Done, continue", { kind: "fix_attention", id: 5 }],
    ["allowlist", "Blocked by your allowlist: docs.test.", "Allow this site", { kind: "fix_attention", id: 5 }],
    ["tab_access", "Druzhe wants to use this tab.", "Hand this tab to Druzhe", { kind: "attach_tab", tabId: 7 }],
    ["upload_folder", "Druzhe may only upload files from folders you allow: docs.test.", "Allow this folder", { kind: "fix_attention", id: 5 }],
  ])("%s renders its message, its fix button sends the fix and Not now declines", async (kind, message, label, req) => {
    const main = card(kind, message);
    expect(main.querySelector("h1")?.textContent).toBe("Needs you");
    expect(main.querySelector(".summary")?.textContent).toBe(message);
    const buttons = main.querySelectorAll("button");
    expect([...buttons].map((b) => b.textContent)).toEqual(["Not now", label]);
    buttons[1].click();
    await vi.waitFor(() => expect(sent[0]).toEqual(req));
    buttons[0].click();
    await vi.waitFor(() => expect(sent).toContainEqual({ kind: "decline_attention", id: 5 }));
  });

  it("a page's text lands as text, never markup", () => {
    const main = card("allowlist", "<img src=x onerror=alert(1)>");
    expect(main.querySelector("img")).toBeNull();
  });

  it("the CAPTCHA card is unchanged", () => {
    const main = card("captcha", "ignored");
    expect(main.querySelector(".summary")?.textContent).toBe("Solve the check on docs.test. Druzhe continues by itself.");
    expect([...main.querySelectorAll("button")].map((b) => b.textContent)).toEqual(["Go to tab"]);
  });
});
