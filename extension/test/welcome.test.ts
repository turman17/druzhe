// @vitest-environment happy-dom
/// <reference types="vite/client" />
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import page from "../static/welcome.html?raw";
import type { PopupRequest } from "../src/background";
import { BREW, CONNECT, NPX, NUDGE_MS, SCRIPT, detectOs, installs, welcomeView } from "../src/onboarding";
import type { PopupState } from "../src/view";

const NOT_FOUND = "Specified native messaging host not found.";
const FORBIDDEN = "Access to the specified native messaging host is forbidden.";
const base: PopupState = { status: "connected", version: "0.2.0", tabs: [], attached: 0, anyTab: false, approvals: [], attention: [], takeover: [] };
const missing: PopupState = { ...base, status: "setup", reason: NOT_FOUND };
const forbidden: PopupState = { ...base, status: "setup", reason: FORBIDDEN };
const linked: PopupState = {
  ...base,
  daemon: {
    version: "0.3.0",
    agents: [
      { name: "Claude Code", present: true, mcp: true, skill: true },
      { name: "Codex", present: true, mcp: false, skill: false },
      { name: "Gemini CLI", present: false, mcp: false, skill: false },
      { name: "Cursor", present: true, skill: true },
    ],
  },
};

describe("onboarding model", () => {
  it.each([
    ["macOS", "mac"],
    ["MacIntel", "mac"],
    ["Linux x86_64", "linux"],
    ["Win32", "windows"],
    ["Windows", "windows"],
    ["", "other"],
  ])("reads the OS from %j", (platform, os) => {
    expect(detectOs(platform)).toBe(os);
  });

  it("offers Homebrew first on macOS, the script on Linux and Node everywhere", () => {
    expect(installs("mac").map((i) => i.command)).toEqual([BREW, SCRIPT, NPX]);
    expect(installs("linux").map((i) => i.command)).toEqual([SCRIPT, NPX]);
    expect(installs("windows").map((i) => i.command)).toEqual([NPX]);
  });

  it("treats a bridge without a daemon as linked, with nothing from the daemon", () => {
    const m = welcomeView({ ...base, status: "offline" }, "mac");
    expect(m.pill).toEqual({ tone: "ok", label: "Linked" });
    expect(m.step).toEqual({ kind: "linked" });
  });

  it("shows only installed agents, and which have everything", () => {
    const m = welcomeView(linked, "mac");
    expect(m.step).toEqual({
      kind: "linked",
      version: "0.3.0",
      agents: [
        { name: "Claude Code", mcp: true, skill: true, connected: true },
        { name: "Codex", mcp: false, skill: false, connected: false },
        { name: "Cursor", skill: true, connected: true },
      ],
    });
  });
});

let state: PopupState;
let sent: PopupRequest[];
let listeners: ((msg: { kind?: string }) => void)[];
let chromeFake: {
  runtime: Record<string, unknown>;
  tabs: Record<string, unknown>;
  windows: Record<string, unknown>;
  sidePanel: { open: ReturnType<typeof vi.fn> };
};
let writeText: ReturnType<typeof vi.fn>;

const body = page
  .match(/<body[^>]*>([\s\S]*)<\/body>/)![1]
  .replace(/<script[^>]*><\/script>/, "");

const text = (sel: string) => document.querySelector(sel)?.textContent ?? "";
/** The Copy button next to `cmd`. */
const copyFor = (cmd: string) =>
  [...document.querySelectorAll(".command")].find((c) => c.querySelector("code")?.textContent === cmd)!.querySelector("button")!;
const commands = () => [...document.querySelectorAll(".command code")].map((c) => c.textContent);

/** Loads welcome.ts against the fake chrome and waits for its first render. */
async function open(s: PopupState, platform = "macOS"): Promise<void> {
  state = s;
  Object.defineProperty(navigator, "userAgentData", { value: { platform }, configurable: true });
  vi.resetModules();
  await import("../src/welcome");
  await vi.waitFor(() => expect(document.querySelector("#body h1, #body .lead")).not.toBeNull());
}

/** The service worker's state_changed broadcast. */
async function change(s: PopupState): Promise<void> {
  state = s;
  listeners.forEach((l) => l({ kind: "state_changed" }));
  await vi.waitFor(() => expect(sent.at(-1)).toEqual({ kind: "get_state" }));
  await Promise.resolve();
}

beforeEach(() => {
  vi.useFakeTimers({ toFake: ["setInterval", "clearInterval"] });
  document.body.innerHTML = body;
  document.body.removeAttribute("data-step");
  sent = [];
  listeners = [];
  writeText = vi.fn(async () => {});
  Object.defineProperty(navigator, "clipboard", { value: { writeText }, configurable: true });
  chromeFake = {
    runtime: {
      sendMessage: vi.fn(async (req: PopupRequest) => {
        sent.push(req);
        return structuredClone(state);
      }),
      onMessage: { addListener: (cb: (msg: { kind?: string }) => void) => listeners.push(cb) },
    },
    tabs: { query: vi.fn(async () => []) },
    windows: { getCurrent: vi.fn(async () => ({ id: 4 })) },
    sidePanel: { open: vi.fn(async () => {}) },
  };
  (globalThis as unknown as { chrome: unknown }).chrome = chromeFake;
});

afterEach(() => {
  vi.clearAllTimers();
  vi.useRealTimers();
});

describe("welcome page", () => {
  it("asks the daemon for its status when it opens", async () => {
    await open(linked);
    expect(sent[0]).toEqual({ kind: "status_ask" });
  });

  it("shows the install steps, easiest first, when the program is missing", async () => {
    await open(missing);
    expect(text("h1")).toBe("Install the Druzhe program");
    expect(text("#pill")).toBe("Not installed");
    expect(commands()).toEqual([BREW, SCRIPT, NPX]);
    expect(text(".steps-list")).toContain("Run druzhe: it connects Claude Code, Codex and Gemini, and this page turns green by itself.");
    expect(text(".waiting")).toBe("Waiting for Druzhe…");
  });

  it("leads with the install script on Linux", async () => {
    await open(missing, "Linux");
    expect(commands()).toEqual([SCRIPT, NPX]);
  });

  it("shows the one connect command when the program does not allow this extension", async () => {
    await open(forbidden);
    expect(text("h1")).toBe("Druzhe is installed but doesn't know this extension yet.");
    expect(text("#pill")).toBe("Not linked");
    expect(commands()).toEqual([CONNECT]);
    expect(text(".card .note")).toContain("Chrome Web Store");
    expect(text(".waiting")).toBe("Waiting for Druzhe…");
  });

  it("confirms the link with the version, the agents and the next steps", async () => {
    await open(linked);
    expect(text("h1")).toBe("Druzhe is installed and linked ✓");
    expect(text("#pill")).toBe("Linked");
    expect(text(".agents dd")).toBe("0.3.0");
    const agents = [...document.querySelectorAll(".agent")].map((a) => [
      a.querySelector(".agent-name")!.textContent,
      [...a.querySelectorAll(".flag")].map((f) => `${f.textContent}:${(f as HTMLElement).dataset.on}`),
    ]);
    expect(agents).toEqual([
      ["Claude Code", ["MCP:true", "Skill:true"]],
      ["Codex", ["MCP:false", "Skill:false"]],
      ["Cursor", ["Skill:true"]],
    ]);
    expect(text(".agents")).not.toContain("to connect your agents");
    const steps = [...document.querySelectorAll(".steps-list .step-title")].map((s) => s.textContent);
    expect(steps).toEqual([
      "Restart your AI app.",
      "Ask it to do something on a website, for example:",
      "Watch the dock on the page, and approve in the side panel.",
      "druzhe ui opens the dashboard.",
    ]);
    expect(document.querySelector(".waiting")).toBeNull();
  });

  it("says to run druzhe when no agent is connected", async () => {
    await open({ ...linked, daemon: { version: "0.3.0", agents: [{ name: "Codex", present: true, mcp: false, skill: false }] } });
    expect(text(".agents")).toContain("Run druzhe to connect your agents.");
    expect(commands()[0]).toBe("druzhe");
  });

  it("stays on linked without agents when the daemon does not answer", async () => {
    await open(base);
    expect(text("h1")).toBe("Druzhe is installed and linked ✓");
    expect(document.querySelector(".agents")).toBeNull();
  });

  it("opens the side panel in this window", async () => {
    await open(linked);
    (document.getElementById("open-panel") as HTMLButtonElement).click();
    await vi.waitFor(() => expect(chromeFake.sidePanel.open).toHaveBeenCalledWith({ windowId: 4 }));
  });

  it("turns linked by itself once the program is installed, and stops nudging", async () => {
    await open(missing);
    vi.advanceTimersByTime(NUDGE_MS);
    await vi.waitFor(() => expect(sent).toContainEqual({ kind: "nudge" }));
    await change(linked);
    await vi.waitFor(() => expect(text("h1")).toBe("Druzhe is installed and linked ✓"));
    expect(document.body.dataset.step).toBe("linked");
    const n = sent.length;
    vi.advanceTimersByTime(NUDGE_MS * 3);
    expect(sent.length).toBe(n);
  });

  it("goes from missing to the connect command when only the id is missing", async () => {
    await open(missing);
    await change(forbidden);
    await vi.waitFor(() => expect(commands()).toEqual([CONNECT]));
  });

  it("copies a command, and keeps saying Copied through the nudges", async () => {
    await open(missing);
    const copy = copyFor(BREW);
    copy.click();
    await vi.waitFor(() => expect(copy.textContent).toBe("Copied"));
    expect(writeText).toHaveBeenCalledWith(BREW);
    vi.advanceTimersByTime(NUDGE_MS);
    await vi.waitFor(() => expect(sent).toContainEqual({ kind: "nudge" }));
    await Promise.resolve();
    expect(copyFor(BREW).textContent).toBe("Copied");
  });
});
