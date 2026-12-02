// Thin DOM layer: asks the service worker for state, renders view(state), forwards clicks.

import type { PopupRequest } from "./background";
import { view, type Body, type PopupState } from "./view";

const $ = <T extends HTMLElement>(id: string) => document.getElementById(id) as T;

let error = "";

async function request(req: PopupRequest): Promise<void> {
  const res = (await chrome.runtime.sendMessage(req)) as PopupState | { error: string };
  if ("error" in res) {
    error = res.error;
    return request({ kind: "get_state" });
  }
  const [tab] = await chrome.tabs.query({ active: true, currentWindow: true });
  render(res, tab?.id);
}

function el<K extends keyof HTMLElementTagNameMap>(
  tag: K,
  props: Partial<HTMLElementTagNameMap[K]> = {},
  ...children: (Node | string)[]
): HTMLElementTagNameMap[K] {
  const node = Object.assign(document.createElement(tag), props);
  node.append(...children);
  return node;
}

function icon(name: string): HTMLElement {
  return el("span", { className: `icon ${name}`, ariaHidden: "true" });
}

function act(label: string, className: string, req: PopupRequest, disabled = false): HTMLButtonElement {
  return el("button", {
    className,
    disabled,
    onclick: () => {
      error = "";
      void request(req);
    },
  }, label);
}

function command(text: string): HTMLElement {
  const copy = el("button", { className: "ghost small", ariaLabel: `Copy ${text}` }, "Copy");
  copy.onclick = async () => {
    await navigator.clipboard.writeText(text);
    copy.replaceChildren(icon("check"), "Copied");
  };
  return el("div", { className: "command" }, el("code", {}, text), copy);
}

function row(label: string, value: string): HTMLElement {
  return el("div", { className: "row" }, el("dt", {}, label), el("dd", {}, value));
}

function body(b: Body, currentTabId?: number): Node[] {
  switch (b.kind) {
    case "connecting":
      return [el("p", { className: "lead" }, "Connecting to the bagent bridge…")];
    case "setup":
      return [
        el("h1", {}, "Set up the bridge"),
        el("p", { className: "lead" }, "Run this once in a terminal. The extension connects by itself afterwards."),
        command(b.command),
        act("Retry", "primary", { kind: "retry" }),
      ];
    case "offline":
      return [
        el("h1", {}, icon("plug"), "Daemon offline"),
        el("p", { className: "lead" }, "Druzhe can’t act until the daemon is back. Start it in a terminal:"),
        command(b.command),
        ...(b.lastSeen !== undefined ? [el("dl", {}, row("Last seen", b.lastSeen))] : []),
        act("Retry", "primary", { kind: "retry" }),
      ];
    case "idle":
      return [
        el("dl", {}, ...b.rows.map(([k, v]) => row(k, v))),
        act("Attach this tab", "primary", { kind: "attach_tab", tabId: currentTabId ?? -1 }, !b.canAttach),
        el("p", { className: "note" }, "Druzhe acts only in tabs you attach."),
      ];
    case "attached":
      return [
        el(
          "div",
          { className: "tab" },
          icon("globe"),
          el("div", { className: "tab-text" }, el("p", { className: "tab-title" }, b.title), el("p", { className: "tab-origin" }, b.origin)),
        ),
        act("Detach tab", "secondary", { kind: "detach_tab" }),
      ];
  }
}

function render(s: PopupState, currentTabId?: number): void {
  const m = view(s, currentTabId);
  const pill = $("pill");
  pill.textContent = m.pill.label;
  pill.dataset.tone = m.pill.tone;
  // Only touch the live region on a real change, so re-renders don't repeat the announcement.
  if ($("live").textContent !== m.announce) $("live").textContent = m.announce;

  const main = $("body");
  // Keep keyboard focus on the same control across a re-render.
  const focused = main.contains(document.activeElement) ? (document.activeElement as HTMLElement).textContent : undefined;
  main.replaceChildren(...body(m.body, currentTabId), el("p", { className: "error", role: "alert" }, error));
  if (focused) [...main.querySelectorAll("button")].find((b) => b.textContent === focused)?.focus();

  const dash = $<HTMLAnchorElement>("dashboard");
  dash.hidden = m.dashboardUrl === undefined;
  dash.href = m.dashboardUrl ?? "#";
  $("version").textContent = m.version;
}

chrome.runtime.onMessage.addListener((msg: { kind?: string }) => {
  if (msg.kind === "state_changed") void request({ kind: "get_state" });
});

void request({ kind: "get_state" });
