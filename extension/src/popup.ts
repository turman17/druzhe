// Thin DOM layer: asks the service worker for state, renders view(state), forwards clicks.

import { approvalKey, rememberFor, type Remember } from "./approvals";
import type { PopupRequest } from "./background";
import { view, type Body, type PopupState, type TabRow } from "./view";

const $ = <T extends HTMLElement>(id: string) => document.getElementById(id) as T;

let error = "";

async function request(req: PopupRequest): Promise<void> {
  let res: PopupState | { error: string } | undefined;
  try {
    res = await chrome.runtime.sendMessage(req);
  } catch (e) {
    res = { error: e instanceof Error ? e.message : String(e) };
  }
  if (res === undefined || "error" in res) {
    // Never leave a blank Connecting: say why the service worker did not answer.
    error = res?.error ?? "The extension’s service worker did not answer.";
    if (req.kind !== "get_state") return request({ kind: "get_state" });
    $("body").replaceChildren(el("p", { className: "lead" }, "Can’t reach the extension’s service worker."), el("p", { className: "error", role: "alert" }, error));
    return;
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

function act(label: string, className: string, req: PopupRequest, disabled = false, ariaLabel?: string): HTMLButtonElement {
  return el("button", {
    className,
    disabled,
    ...(ariaLabel !== undefined && { ariaLabel }),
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
        ...(b.reason !== undefined ? [el("p", { className: "note" }, `Chrome said: ${b.reason}`)] : []),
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
    case "connected":
      return [
        el("dl", {}, ...b.rows.map(([k, v]) => row(k, v))),
        el(
          "section",
          { className: "tabs" },
          el("h2", {}, "Tabs Druzhe can use"),
          b.tabs.length > 0
            ? el("ul", {}, ...b.tabs.map(tabRow))
            : el("p", { className: "note" }, "None yet. Druzhe opens its own tabs, or you can attach this one."),
        ),
        act("Attach this tab", "primary", { kind: "attach_tab", tabId: currentTabId ?? -1 }, !b.canAttach),
        anyTab(b.anyTab),
      ];
    case "approval":
      return approval(b);
    case "attention":
      return [
        el("h1", {}, "Needs you"),
        el("p", { className: "summary" }, `Solve the check on ${b.site}. Druzhe continues by itself.`),
        ...(b.tabId !== null ? [act("Go to tab", "primary", { kind: "go_to_tab", tabId: b.tabId })] : []),
      ];
  }
}

/** The remember choice for the approval on screen; kept here so a re-render does not reset it. */
let remember: { id: number; choice?: Remember } | undefined;

function approval(b: Extract<Body, { kind: "approval" }>): Node[] {
  if (remember?.id !== b.id) remember = { id: b.id };
  const answer = (label: string, className: string, approve: boolean): HTMLButtonElement =>
    el("button", {
      className,
      id: approve ? "approve" : "deny",
      onclick: () => {
        error = "";
        deny.disabled = approve_.disabled = true;
        const r = rememberFor(remember?.choice, approve);
        void request({ kind: "answer", id: b.id, approve, ...(r !== undefined && { remember: r }) });
      },
    }, label);
  const deny = answer("Deny", "secondary", false);
  const approve_ = answer("Approve", "primary", true);
  const option = (choice: Remember, label: string): HTMLElement => {
    const input = el("input", { type: "checkbox", id: `remember-${choice}`, checked: remember?.choice === choice });
    input.onchange = () => {
      remember = { id: b.id, ...(input.checked && { choice }) };
      // The two are exclusive: ticking one clears the other.
      const other = document.getElementById(`remember-${choice === "allow" ? "ask" : "allow"}`);
      if (input.checked && other instanceof HTMLInputElement) other.checked = false;
    };
    return el("label", { className: "check", htmlFor: input.id }, input, label);
  };
  return [
    el("h1", {}, "Needs approval", ...(b.position !== undefined ? [el("span", { className: "position" }, b.position)] : [])),
    el("p", { className: "summary" }, b.summary),
    el("dl", {}, row("Origin", b.origin), row("Why", b.reason)),
    ...(b.keys.length > 0 ? [el("ul", { className: "chips", ariaLabel: "Profile values it fills" }, ...b.keys.map((k) => el("li", { className: "chip" }, k)))] : []),
    el("div", { className: "remember" }, option("allow", `Always allow on ${b.site}`), option("ask", `Always ask on ${b.site}`)),
    el("div", { className: "actions" }, deny, approve_),
    el("p", { className: "note" }, "Enter denies · ⌘/Ctrl+Enter approves"),
  ];
}

function tabRow(t: TabRow): HTMLElement {
  return el(
    "li",
    { className: "tab" },
    icon("globe"),
    el("div", { className: "tab-text" }, el("p", { className: "tab-title" }, t.title), el("p", { className: "tab-origin" }, t.host)),
    el("span", { className: `badge ${t.badge === "Agent" ? "agent" : "user"}` }, t.badge),
    act("×", "ghost small remove", { kind: "remove_tab", tabId: t.id }, false, t.remove),
  );
}

function anyTab(on: boolean): HTMLElement {
  const input = el("input", { type: "checkbox", role: "switch", checked: on, id: "any-tab" });
  input.setAttribute("aria-describedby", "any-tab-note");
  input.onchange = () => {
    error = "";
    void request({ kind: "set_any_tab", value: input.checked });
  };
  return el(
    "div",
    { className: "switch" },
    el("label", { htmlFor: "any-tab" }, el("span", { className: "switch-label" }, "Any tab"), input),
    el("p", { className: "note warn", id: "any-tab-note" }, "Druzhe can read and act in every tab you have open"),
  );
}

/** The approval on screen, so Deny takes focus once per new request and not on every refresh. */
let shown: number | undefined;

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
  const id = m.body.kind === "approval" ? m.body.id : undefined;
  if (id !== undefined && id !== shown) $("deny").focus();
  else if (focused) [...main.querySelectorAll("button")].find((b) => b.textContent === focused)?.focus();
  shown = id;

  const dash = $<HTMLAnchorElement>("dashboard");
  dash.hidden = m.dashboardUrl === undefined;
  dash.href = m.dashboardUrl ?? "#";
  $("version").textContent = m.version;
}

document.addEventListener("keydown", (e) => {
  const choice = approvalKey(e);
  const button = choice && document.getElementById(choice);
  if (!(button instanceof HTMLButtonElement) || button.disabled) return;
  // Without this, Enter on a focused Approve would click it as well as deny.
  e.preventDefault();
  button.click();
});

chrome.runtime.onMessage.addListener((msg: { kind?: string }) => {
  if (msg.kind === "state_changed") void request({ kind: "get_state" });
});

void request({ kind: "get_state" });
