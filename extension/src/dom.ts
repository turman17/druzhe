// DOM pieces the popup and the side panel share: the request loop to the service worker and the
// approval, check and setup cards. Page data (summaries, sent fields) only ever lands in text nodes.

import { approvalKey, rememberFor, type Remember } from "./approvals";
import type { PopupRequest } from "./background";
import { OPENING } from "./settings";
import type { Body, PopupState, SendingView, UpdateLine } from "./view";

export const $ = <T extends HTMLElement>(id: string) => document.getElementById(id) as T;

export function el<K extends keyof HTMLElementTagNameMap>(
  tag: K,
  props: Partial<HTMLElementTagNameMap[K]> = {},
  ...children: (Node | string)[]
): HTMLElementTagNameMap[K] {
  const node = Object.assign(document.createElement(tag), props);
  node.append(...children);
  return node;
}

export function icon(name: string): HTMLElement {
  return el("span", { className: `icon ${name}`, ariaHidden: "true" });
}

export function row(label: string, value: string): HTMLElement {
  return el("div", { className: "row" }, el("dt", {}, label), el("dd", {}, value));
}

export function command(text: string): HTMLElement {
  const copy = el("button", { className: "ghost small", ariaLabel: `Copy ${text}` }, "Copy");
  copy.onclick = async () => {
    await navigator.clipboard.writeText(text);
    copy.replaceChildren(icon("check"), "Copied");
  };
  return el("div", { className: "command" }, el("code", {}, text), copy);
}

/** The gear button in a header: opens the dashboard's Settings. */
export function settingsButton(requests: Requests): void {
  const b = document.getElementById("settings");
  if (b !== null) b.onclick = () => void requests.busy(OPENING, { kind: "open_settings" });
}

/** "Druzhe 0.1.2 is available" with What's new and Update, or how the update is going. */
export function updateNotice(u: UpdateLine | undefined, requests: Requests): HTMLElement[] {
  if (u === undefined) return [];
  return [
    el(
      "div",
      { className: `update${u.tone === "danger" ? " failed" : ""}`, role: "status" },
      el("span", { className: "update-text" }, u.text),
      ...(u.url !== undefined ? [el("a", { href: u.url, target: "_blank", rel: "noopener" }, "What’s new")] : []),
      ...(u.canUpdate ? [requests.act("Update", "secondary small", { kind: "update_run" })] : []),
    ),
  ];
}

/** The welcome page walks through installing and linking Druzhe; one tab of it is enough. */
export async function openWelcome(): Promise<void> {
  const url = chrome.runtime.getURL("welcome.html");
  const [open] = await chrome.tabs.query({ url });
  if (open?.id !== undefined) {
    await chrome.tabs.update(open.id, { active: true });
    if (open.windowId !== undefined) await chrome.windows.update(open.windowId, { focused: true });
  } else {
    await chrome.tabs.create({ url });
  }
}

/** Talks to the service worker and hands each fresh state to `render`. */
export class Requests {
  /** The last error, shown under the body until the next action. */
  error = "";
  /** What a slow request is doing ("Opening Druzhe settings…"), until it answers. */
  pending = "";
  private pendingReq: PopupRequest | undefined;
  private last: [PopupState, number | undefined] | undefined;

  constructor(private render: (s: PopupState, currentTabId?: number) => void) {
    chrome.runtime.onMessage.addListener((msg: { kind?: string }) => {
      if (msg.kind === "state_changed") void this.send({ kind: "get_state" });
    });
  }

  /** Sends `req`, saying `text` meanwhile; its error, if any, replaces the text. */
  async busy(text: string, req: PopupRequest): Promise<void> {
    this.error = "";
    this.pending = text;
    this.pendingReq = req;
    if (this.last !== undefined) this.render(...this.last);
    await this.send(req);
  }

  async send(req: PopupRequest): Promise<void> {
    let res: PopupState | { error: string } | undefined;
    try {
      res = await chrome.runtime.sendMessage(req);
    } catch (e) {
      res = { error: e instanceof Error ? e.message : String(e) };
    }
    if (req === this.pendingReq) {
      this.pending = "";
      this.pendingReq = undefined;
    }
    if (res === undefined || "error" in res) {
      // Never leave a blank Connecting: say why the service worker did not answer.
      this.error = res?.error ?? "The extension’s service worker did not answer.";
      if (req.kind !== "get_state") return this.send({ kind: "get_state" });
      $("body").replaceChildren(el("p", { className: "lead" }, "Can’t reach the extension’s service worker."), el("p", { className: "error", role: "alert" }, this.error));
      return;
    }
    const [tab] = await chrome.tabs.query({ active: true, currentWindow: true });
    this.last = [res, tab?.id];
    this.render(res, tab?.id);
  }

  /** A button that clears the error and sends `req`. */
  act(label: string, className: string, req: PopupRequest, disabled = false, ariaLabel?: string): HTMLButtonElement {
    return el("button", {
      className,
      disabled,
      ...(ariaLabel !== undefined && { ariaLabel }),
      onclick: () => {
        this.error = "";
        void this.send(req);
      },
    }, label);
  }

  errorLine(): HTMLElement {
    if (this.error === "" && this.pending !== "") return el("p", { className: "note", role: "status" }, this.pending);
    return el("p", { className: "error", role: "alert" }, this.error);
  }

  /** The setup, offline, approval and check cards; `connected` is each page's own. */
  alert(b: Exclude<Body, { kind: "connected" }>): Node[] {
    switch (b.kind) {
      case "connecting":
        return [el("p", { className: "lead" }, "Connecting to the Druzhe bridge…")];
      case "setup":
        return [
          el("h1", {}, "Set up the bridge"),
          el("p", { className: "lead" }, "Run this once in a terminal. The extension connects by itself afterwards."),
          command(b.command),
          ...(b.reason !== undefined ? [el("p", { className: "note" }, `Chrome said: ${b.reason}`)] : []),
          el("button", { className: "primary", id: "set-up", onclick: () => void openWelcome() }, "Set up Druzhe"),
          this.act("Retry", "secondary", { kind: "retry" }),
        ];
      case "offline":
        return [
          el("h1", {}, icon("plug"), "Daemon offline"),
          el("p", { className: "lead" }, "Druzhe can’t act until the daemon is back. Start it in a terminal:"),
          command(b.command),
          ...(b.lastSeen !== undefined ? [el("dl", {}, row("Last seen", b.lastSeen))] : []),
          this.act("Retry", "primary", { kind: "retry" }),
        ];
      case "approval":
        return this.approval(b);
      case "attention":
        return [
          el("h1", {}, "Needs you"),
          el("p", { className: "summary" }, b.text),
          ...(b.decline !== undefined
            ? [el("div", { className: "actions" }, this.act(b.decline.label, "secondary", b.decline.req), ...(b.fix !== undefined ? [this.act(b.fix.label, "primary", b.fix.req)] : []))]
            : b.fix !== undefined
              ? [this.act(b.fix.label, "primary", b.fix.req)]
              : []),
        ];
    }
  }

  /** The remember choice for the approval on screen; kept here so a re-render does not reset it. */
  private remember: { id: number; choice?: Remember } | undefined;

  private approval(b: Extract<Body, { kind: "approval" }>): Node[] {
    if (this.remember?.id !== b.id) this.remember = { id: b.id };
    const answer = (label: string, className: string, approve: boolean): HTMLButtonElement =>
      el("button", {
        className,
        id: approve ? "approve" : "deny",
        onclick: () => {
          this.error = "";
          deny.disabled = approve_.disabled = true;
          const r = rememberFor(this.remember?.choice, approve);
          void this.send({ kind: "answer", id: b.id, approve, ...(r !== undefined && { remember: r }) });
        },
      }, label);
    const deny = answer("Deny", "secondary", false);
    const approve_ = answer("Approve", "primary", true);
    const option = (choice: Remember, label: string): HTMLElement => {
      const input = el("input", { type: "checkbox", id: `remember-${choice}`, checked: this.remember?.choice === choice });
      input.onchange = () => {
        this.remember = { id: b.id, ...(input.checked && { choice }) };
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
      ...(b.sending !== undefined ? [sending(b.sending)] : []),
      ...(b.keys.length > 0 ? [el("ul", { className: "chips", ariaLabel: "Profile values it fills" }, ...b.keys.map((k) => el("li", { className: "chip" }, k)))] : []),
      el("div", { className: "remember" }, option("allow", `Always allow on ${b.site}`), option("ask", `Always ask on ${b.site}`)),
      el("div", { className: "actions" }, deny, approve_),
      el("p", { className: "note" }, "Enter denies · ⌘/Ctrl+Enter approves"),
    ];
  }
}

/** What the held request will send. */
function sending(s: SendingView): HTMLElement {
  return el(
    "section",
    { className: "sending", ariaLabel: "What will be sent" },
    el("h2", {}, "Will send"),
    el("p", { className: "target" }, s.target),
    ...(s.fields.length > 0 ? [el("dl", { className: "fields" }, ...s.fields.map(([k, v]) => row(k, v)))] : []),
    ...(s.more ? [el("p", { className: "note" }, "More not shown")] : []),
  );
}

/** Enter denies, Cmd/Ctrl+Enter approves, when an approval is on screen. */
export function approvalKeys(): void {
  document.addEventListener("keydown", (e) => {
    const choice = approvalKey(e);
    const button = choice && document.getElementById(choice);
    if (!(button instanceof HTMLButtonElement) || button.disabled) return;
    // Without this, Enter on a focused Approve would click it as well as deny.
    e.preventDefault();
    button.click();
  });
}

/** Keeps keyboard focus on the same control across a re-render, and focuses Deny once per new approval. */
export class Focus {
  private shown: number | undefined;

  replace(main: HTMLElement, nodes: Node[], approvalId: number | undefined): void {
    const focused = main.contains(document.activeElement) ? (document.activeElement as HTMLElement).textContent : undefined;
    main.replaceChildren(...nodes);
    if (approvalId !== undefined && approvalId !== this.shown) $("deny")?.focus();
    else if (focused) [...main.querySelectorAll("button")].find((b) => b.textContent === focused)?.focus();
    this.shown = approvalId;
  }
}

export function header(m: { pill: { tone: string; label: string }; announce: string; dashboardUrl?: string; version: string; banner?: string }): void {
  // The "Approvals off" banner, on the pages that have its slot.
  const banner = document.getElementById("banner");
  if (banner !== null) {
    banner.hidden = m.banner === undefined;
    banner.textContent = m.banner ?? "";
  }
  const pill = $("pill");
  pill.textContent = m.pill.label;
  pill.dataset.tone = m.pill.tone;
  // Only touch the live region on a real change, so re-renders don't repeat the announcement.
  if ($("live").textContent !== m.announce) $("live").textContent = m.announce;
  const dash = $<HTMLAnchorElement>("dashboard");
  dash.hidden = m.dashboardUrl === undefined;
  dash.href = m.dashboardUrl ?? "#";
  $("version").textContent = m.version;
}
