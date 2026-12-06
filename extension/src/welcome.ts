// Welcome page, opened on install and from "Set up Druzhe": says whether the Druzhe program is
// missing, installed but not allowing this extension, or linked, and what to do next. Renders
// welcomeView(state); the service worker's state_changed moves it along by itself.

import { $, Requests, command, el, header, icon } from "./dom";
import { DASHBOARD, EXAMPLE, NUDGE_MS, detectOs, welcomeView, type AgentRow, type Step } from "./onboarding";
import { OPENING } from "./settings";
import type { PopupState } from "./view";

const nav = navigator as Navigator & { userAgentData?: { platform: string } };
const os = detectOs(nav.userAgentData?.platform || nav.platform);
const requests = new Requests(render);
let shown = "";
let waiting = false;

/** Text with `code` spans, for copy like "Run `druzhe` to …". */
function rich(text: string): (Node | string)[] {
  return text.split("`").map((part, i) => (i % 2 === 1 ? el("code", {}, part) : part));
}

function waitingLine(): HTMLElement {
  return el("p", { className: "waiting" }, el("span", { className: "spinner", ariaHidden: "true" }), "Waiting for Druzhe…");
}

function numbered(n: number, ...children: Node[]): HTMLElement {
  return el("li", { className: "step" }, el("span", { className: "num", ariaHidden: "true" }, String(n)), el("div", { className: "step-body" }, ...children));
}

/** A step whose action sits beside its text. */
function inline(li: HTMLElement): HTMLElement {
  li.querySelector(".step-body")!.classList.add("inline");
  return li;
}

function missing(s: Extract<Step, { kind: "missing" }>): Node[] {
  return [
    el("h1", {}, "Install the Druzhe program"),
    el("p", { className: "lead" }, "This extension lets Druzhe act in your Chrome. Druzhe itself runs on your computer."),
    el(
      "ol",
      { className: "card steps-list" },
      numbered(
        1,
        el("p", { className: "step-title" }, "Install it in a terminal"),
        ...s.installs.flatMap((i) => [el("p", { className: "label" }, i.label), command(i.command)]),
      ),
      numbered(2, el("p", { className: "step-title" }, ...rich("Run `druzhe`: it connects Claude Code, Codex and Gemini, and this page turns green by itself."))),
    ),
    waitingLine(),
  ];
}

function forbidden(s: Extract<Step, { kind: "forbidden" }>): Node[] {
  return [
    el("h1", {}, "Druzhe is installed but doesn't know this extension yet."),
    el(
      "div",
      { className: "card" },
      el("p", { className: "step-title" }, "Run this once in a terminal"),
      command(s.command),
      el(
        "p",
        { className: "note" },
        "Druzhe only talks to extensions it knows by ID. This copy has a new one, for example after an install from the Chrome Web Store. This page updates by itself.",
      ),
    ),
    waitingLine(),
  ];
}

function flag(label: string, on: boolean | undefined): HTMLElement[] {
  if (on === undefined) return [];
  const f = el("span", { className: "flag" }, ...(on ? [icon("check")] : []), label);
  f.dataset.on = String(on);
  f.title = `${label} ${on ? "connected" : "not connected"}`;
  return [f];
}

function agents(version: string, rows: AgentRow[]): HTMLElement {
  const any = rows.some((a) => a.connected);
  return el(
    "section",
    { className: "card agents", ariaLabel: "Druzhe and your agents" },
    el("dl", {}, el("div", { className: "row" }, el("dt", {}, "Druzhe"), el("dd", {}, version))),
    ...(rows.length > 0
      ? [
          el(
            "ul",
            { className: "agent-list" },
            ...rows.map((a) => el("li", { className: "agent" }, el("span", { className: "agent-name" }, a.name), ...flag("MCP", a.mcp), ...flag("Skill", a.skill))),
          ),
        ]
      : []),
    ...(any ? [] : [el("p", { className: "lead" }, ...rich("Run `druzhe` to connect your agents.")), command("druzhe")]),
  );
}

async function openPanel(): Promise<void> {
  try {
    const win = await chrome.windows.getCurrent();
    await chrome.sidePanel.open({ windowId: win.id! });
  } catch (e) {
    requests.error = e instanceof Error ? e.message : String(e);
    void requests.send({ kind: "get_state" });
  }
}

function linked(s: Extract<Step, { kind: "linked" }>): Node[] {
  const prompt = command(EXAMPLE);
  prompt.classList.add("prompt");
  return [
    el("h1", { className: "done" }, "Druzhe is installed and linked ✓"),
    ...(s.version !== undefined ? [agents(s.version, s.agents ?? [])] : []),
    el("h2", {}, "Next steps"),
    el(
      "ol",
      { className: "card steps-list" },
      numbered(1, el("p", { className: "step-title" }, "Restart your AI app.")),
      numbered(2, el("p", { className: "step-title" }, "Ask it to do something on a website, for example:"), prompt),
      inline(numbered(
        3,
        el("p", { className: "step-title" }, "Watch the dock on the page, and approve in the side panel."),
        el("button", { className: "secondary fit", id: "open-panel", onclick: () => void openPanel() }, "Open side panel"),
      )),
      inline(numbered(4, el("p", { className: "step-title" }, ...rich(`\`${DASHBOARD}\` opens the dashboard.`)), command(DASHBOARD))),
    ),
    el(
      "p",
      { className: "lead" },
      "Choose what Druzhe may do without asking, and which agents may act: ",
      el("button", { className: "secondary fit inline-button", id: "open-settings", onclick: () => void requests.busy(OPENING, { kind: "open_settings" }) }, "Settings"),
    ),
  ];
}

function render(s: PopupState): void {
  const m = welcomeView(s, os);
  header(m);
  // Re-render only on news, so a Copied label and the spinner survive the nudges.
  const key = JSON.stringify(m.step) + requests.error + requests.pending;
  waiting = m.step.kind === "missing" || m.step.kind === "forbidden";
  if (key === shown) return;
  shown = key;
  const step = m.step;
  const nodes =
    step.kind === "missing"
      ? missing(step)
      : step.kind === "forbidden"
        ? forbidden(step)
        : step.kind === "linked"
          ? linked(step)
          : [el("p", { className: "lead" }, "Checking for Druzhe…")];
  $("body").replaceChildren(...nodes, requests.errorLine());
  document.body.dataset.step = step.kind;
}

setInterval(() => {
  if (waiting) void requests.send({ kind: "nudge" });
}, NUDGE_MS);
// Agents may have been connected since the daemon last said; ask again, which also renders.
void requests.send({ kind: "status_ask" });
