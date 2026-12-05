// @vitest-environment happy-dom
/// <reference types="vite/client" />
import { beforeEach, describe, expect, it, vi } from "vitest";
import page from "../static/options.html?raw";
import { indicator } from "../src/approvals";
import type { PopupRequest } from "../src/background";
import { OFF_BANNER, OFF_WARNING, added, parsePermissions, rememberedUrl, type Permissions } from "../src/permissions";
import { panelView, view, type PopupState } from "../src/view";

const permissions: Permissions = {
  approvals_mode: "ask",
  trusted_sites: ["news.test"],
  native_dialog: false,
  agents: [
    { id: "claude", label: "Claude Code", access: "act" },
    { id: "codex", label: "Codex", access: "read" },
    { id: "other", label: "Other agents", access: "act" },
  ],
  sites: [],
  upload_dirs: ["~/Documents/cv"],
  profile_keys: ["email", "phone"],
};
const base: PopupState = {
  status: "connected",
  version: "0.2.0",
  tabs: [{ id: 3, title: "Inbox", url: "https://mail.test/", owner: "user" }],
  attached: 1,
  anyTab: false,
  approvals: [],
  attention: [],
  takeover: [],
  permissions,
};

let state: PopupState;
let sent: PopupRequest[];
let listeners: ((msg: { kind?: string }) => void)[];

const body = page.match(/<body[^>]*>([\s\S]*)<\/body>/)![1].replace(/<script[^>]*><\/script>/, "");
const text = (sel: string) => document.querySelector(sel)?.textContent ?? "";
const button = (label: string) => [...document.querySelectorAll("button")].find((b) => b.textContent === label || b.ariaLabel === label) as HTMLButtonElement;

async function open(s: PopupState): Promise<void> {
  state = s;
  vi.resetModules();
  await import("../src/options");
  await vi.waitFor(() => expect(document.querySelector("#body h1")).not.toBeNull());
}

beforeEach(() => {
  document.body.innerHTML = body;
  sent = [];
  listeners = [];
  (globalThis as unknown as { chrome: unknown }).chrome = {
    runtime: {
      sendMessage: vi.fn(async (req: PopupRequest) => {
        sent.push(req);
        if (req.kind === "profile_show") return { ...structuredClone(state), revealed: { key: req.key, value: "me@x.test" } };
        return structuredClone(state);
      }),
      onMessage: { addListener: (cb: (msg: { kind?: string }) => void) => listeners.push(cb) },
    },
    tabs: { query: vi.fn(async () => []) },
  };
});

describe("permissions model", () => {
  it("reads the daemon's settings, with safe defaults for anything odd", () => {
    expect(parsePermissions({ approvals_mode: "off", agents: [{ id: "codex", label: "Codex", access: "read" }, { id: "x", access: "maybe" }] })).toEqual({
      approvals_mode: "off",
      trusted_sites: [],
      native_dialog: false,
      agents: [{ id: "codex", label: "Codex", access: "read" }],
      sites: [],
      upload_dirs: [],
      profile_keys: [],
    });
    expect(parsePermissions({ approvals_mode: "never" }).approvals_mode).toBe("ask");
  });

  it("adds an entry once and links to the remembered buttons", () => {
    expect(added(["a.test"], " b.test ")).toEqual(["a.test", "b.test"]);
    expect(added(["a.test"], "a.test")).toBeUndefined();
    expect(added([], "  ")).toBeUndefined();
    expect(rememberedUrl("http://127.0.0.1:3100/#token=t")).toBe("http://127.0.0.1:3100/?page=approvals#token=t");
    expect(rememberedUrl(undefined)).toBeUndefined();
  });

  it("badges the icon OFF and shows a banner everywhere while approvals are off", () => {
    expect(indicator(0, 0, 0, true)).toEqual({ icon: "idle", badge: "OFF" });
    expect(indicator(2, 0, 0, true).badge).toBe("2");
    const off: PopupState = { ...base, permissions: { ...permissions, approvals_mode: "off" } };
    expect(view(off).banner).toBe(OFF_BANNER);
    expect(panelView(off).banner).toBe(OFF_BANNER);
    expect(view(base).banner).toBeUndefined();
    // While the daemon is away, the last known mode still shows.
    expect(view({ ...base, status: "offline", permissions: undefined, approvalsOff: true }).banner).toBe(OFF_BANNER);
  });
});

describe("options page", () => {
  it("renders every section", async () => {
    await open(base);
    const titles = [...document.querySelectorAll("section h2")].map((h) => h.textContent);
    expect(titles).toEqual(["Approvals", "Agents", "Sites", "Folders", "Your data", "Tabs"]);
    expect([...document.querySelectorAll("#trusted code")].map((c) => c.textContent)).toEqual(["news.test"]);
    expect((document.getElementById("access-codex") as HTMLSelectElement).value).toBe("read");
    expect(text("#tabs .item-label")).toBe("Inbox");
    expect((document.getElementById("banner") as HTMLElement).hidden).toBe(true);
  });

  it("asks before turning approvals off, and only then sends it", async () => {
    await open(base);
    const sw = document.getElementById("dont-ask") as HTMLInputElement;
    expect(sw.checked).toBe(false);
    sw.checked = true;
    sw.dispatchEvent(new Event("change"));
    await vi.waitFor(() => expect(text(".confirm .summary")).toBe(OFF_WARNING));
    expect(sent.some((r) => r.kind === "put_settings")).toBe(false);
    button("Keep asking").click();
    await vi.waitFor(() => expect(document.querySelector(".confirm")).toBeNull());
    expect(sent.some((r) => r.kind === "put_settings")).toBe(false);

    const again = document.getElementById("dont-ask") as HTMLInputElement;
    again.checked = true;
    again.dispatchEvent(new Event("change"));
    await vi.waitFor(() => expect(document.querySelector(".confirm")).not.toBeNull());
    button("Turn approvals off").click();
    await vi.waitFor(() => expect(sent).toContainEqual({ kind: "put_settings", settings: { approvals_mode: "off" } }));
  });

  it("shows the banner while approvals are off, and turns them on without asking", async () => {
    await open({ ...base, permissions: { ...permissions, approvals_mode: "off" } });
    const banner = document.getElementById("banner") as HTMLElement;
    expect(banner.hidden).toBe(false);
    expect(banner.textContent).toBe(OFF_BANNER);
    const sw = document.getElementById("dont-ask") as HTMLInputElement;
    expect(sw.checked).toBe(true);
    sw.checked = false;
    sw.dispatchEvent(new Event("change"));
    await vi.waitFor(() => expect(sent).toContainEqual({ kind: "put_settings", settings: { approvals_mode: "ask" } }));
  });

  it("hides profile values until Show", async () => {
    await open(base);
    expect([...document.querySelectorAll("#your-data .value")].map((v) => v.textContent)).toEqual(["••••••", "••••••"]);
    expect(document.body.textContent).not.toContain("me@x.test");
    button("Show email").click();
    await vi.waitFor(() => expect(text("#your-data .value:not(.hidden)")).toBe("me@x.test"));
    expect(sent).toContainEqual({ kind: "profile_show", key: "email" });
    button("Hide email").click();
    await vi.waitFor(() => expect(document.body.textContent).not.toContain("me@x.test"));
  });

  it("adds, edits and deletes profile values", async () => {
    await open(base);
    (document.getElementById("profile-key") as HTMLInputElement).value = "city";
    (document.getElementById("profile-value") as HTMLInputElement).value = "Kyiv";
    (document.querySelector("#your-data .add button") as HTMLButtonElement).click();
    await vi.waitFor(() => expect(sent).toContainEqual({ kind: "profile_put", key: "city", value: "Kyiv" }));
    // Let the Add's reply render first.
    await new Promise((r) => setTimeout(r, 0));
    button("Edit phone").click();
    await vi.waitFor(() => expect(document.getElementById("edit-phone")).not.toBeNull());
    (document.getElementById("edit-phone") as HTMLInputElement).value = "+380";
    button("Save").click();
    await vi.waitFor(() => expect(sent).toContainEqual({ kind: "profile_put", key: "phone", value: "+380" }));
    button("Delete email").click();
    await vi.waitFor(() => expect(text("#your-data")).toContain("Delete email?"));
    [...document.querySelectorAll("#your-data button.danger")].forEach((b) => (b as HTMLButtonElement).click());
    await vi.waitFor(() => expect(sent).toContainEqual({ kind: "profile_delete", key: "email" }));
  });

  it("sends agent access, trusted sites and folders to the daemon", async () => {
    await open(base);
    const select = document.getElementById("access-other") as HTMLSelectElement;
    select.value = "off";
    select.dispatchEvent(new Event("change"));
    await vi.waitFor(() =>
      expect(sent).toContainEqual({ kind: "put_settings", settings: { agents: [{ id: "other", label: "Other agents", access: "off" }] } }),
    );
    (document.getElementById("trusted-new") as HTMLInputElement).value = "shop.test";
    (document.querySelector("#trusted .add button") as HTMLButtonElement).click();
    await vi.waitFor(() => expect(sent).toContainEqual({ kind: "put_settings", settings: { trusted_sites: ["news.test", "shop.test"] } }));
    button("Remove ~/Documents/cv").click();
    await vi.waitFor(() => expect(sent).toContainEqual({ kind: "put_settings", settings: { upload_dirs: [] } }));
  });

  it("says why a change was refused", async () => {
    await open({ ...base, permissionsError: "trusted sites: bad origin pattern" });
    expect(text("#body p.error[role=alert]")).toBe("trusted sites: bad origin pattern");
  });

  it("asks for the settings when the daemon has not sent them, and keeps tabs usable", async () => {
    await open({ ...base, permissions: undefined });
    expect(text("#body .lead")).toBe("Loading settings from Druzhe…");
    expect(sent).toContainEqual({ kind: "settings_get" });
    expect([...document.querySelectorAll("section h2")].map((h) => h.textContent)).toEqual(["Tabs"]);
  });
});
