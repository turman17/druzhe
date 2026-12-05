// Permissions page (options_ui, the gear in the popup and side panel): approvals and trusted sites,
// what each agent may do, the allowlist, upload folders, the profile values agents fill by
// placeholder, and tabs. The daemon owns these settings (the dashboard edits the same ones): every
// change goes to it, and its answer comes back as new state. Profile values are shown only on Show.

import { $, Requests, el, header, icon } from "./dom";
import { ACCESS, OFF_WARNING, added, removed, rememberedUrl, type Access, type Permissions } from "./permissions";
import { view, type PopupState } from "./view";

const requests = new Requests(render);
let last: PopupState | undefined;
/** "Don't ask me" was switched on and waits for the user to confirm it. */
let confirmingOff = false;
/** Profile values the user chose to see, until Hide or the page closes. */
const shown = new Map<string, string>();
let editing: string | undefined;
let deleting: string | undefined;
let asked = false;

function rerender(): void {
  if (last !== undefined) render(last);
}

function put(settings: Partial<Permissions>): void {
  requests.error = "";
  void requests.send({ kind: "put_settings", settings });
}

function section(id: string, title: string, ...children: Node[]): HTMLElement {
  return el("section", { className: "card", id, ariaLabel: title }, el("h2", {}, title), ...children);
}

function toggle(id: string, label: string, on: boolean, change: (on: boolean) => void, note?: string, warn = false): HTMLElement {
  const input = el("input", { type: "checkbox", role: "switch", checked: on, id });
  input.onchange = () => change(input.checked);
  const parts: Node[] = [el("label", { htmlFor: id }, el("span", { className: "switch-label" }, label), input)];
  if (note !== undefined) {
    input.setAttribute("aria-describedby", `${id}-note`);
    parts.push(el("p", { className: warn ? "note warn" : "note", id: `${id}-note` }, note));
  }
  return el("div", { className: "switch" }, ...parts);
}

/** A list of entries with × to remove and a field to add one. */
function listEditor(id: string, items: string[], placeholder: string, empty: string, save: (next: string[]) => void): HTMLElement {
  const input = el("input", { type: "text", id: `${id}-new`, placeholder, ariaLabel: placeholder, autocomplete: "off", spellcheck: false });
  const add = (): void => {
    const next = added(items, input.value);
    if (next === undefined) return;
    input.value = "";
    save(next);
  };
  input.onkeydown = (e) => {
    if (e.key === "Enter") add();
  };
  return el(
    "div",
    { className: "list", id },
    items.length > 0
      ? el(
          "ul",
          {},
          ...items.map((x) =>
            el("li", { className: "item" }, el("code", {}, x), el("button", { className: "ghost small remove", ariaLabel: `Remove ${x}`, onclick: () => save(removed(items, x)) }, "×")),
          ),
        )
      : el("p", { className: "note" }, empty),
    el("div", { className: "add" }, input, el("button", { className: "secondary small", onclick: add }, "Add")),
  );
}

function approvals(p: Permissions, dashboardUrl: string | undefined): HTMLElement {
  const off = p.approvals_mode === "off";
  const confirm = confirmingOff
    ? [
        el(
          "div",
          { className: "confirm", role: "alertdialog", ariaLabel: "Turn approvals off?" },
          el("p", { className: "summary" }, OFF_WARNING),
          el("p", { className: "note" }, "CAPTCHAs still come to you, and agents still never see your profile values."),
          el(
            "div",
            { className: "actions" },
            el("button", { className: "secondary", id: "off-cancel", onclick: () => ((confirmingOff = false), rerender()) }, "Keep asking"),
            el("button", { className: "danger", id: "off-confirm", onclick: () => ((confirmingOff = false), put({ approvals_mode: "off" })) }, "Turn approvals off"),
          ),
        ),
      ]
    : [];
  const remembered = rememberedUrl(dashboardUrl);
  return section(
    "approvals",
    "Approvals",
    el("p", { className: "lead" }, off ? "Druzhe sends without asking you. Everything it does is still logged." : "Druzhe asks you before anything that sends data: forms, posts, payments."),
    el("h3", {}, "Trusted sites"),
    el(
      "p",
      { className: "note" },
      "Druzhe doesn't ask before sending from these sites to these sites; anything going elsewhere, or from another site's frame, is still asked. Still logged. Without http:// a site is trusted over https only.",
    ),
    listEditor("trusted", p.trusted_sites, "shop.example.com", "None: Druzhe asks on every site.", (next) => put({ trusted_sites: next })),
    toggle(
      "dont-ask",
      "Don't ask me (all sites)",
      off || confirmingOff,
      (on) => {
        if (on) {
          confirmingOff = true;
          rerender();
        } else {
          confirmingOff = false;
          put({ approvals_mode: "ask" });
        }
      },
      off ? "On: nothing is asked. The toolbar icon says OFF until you turn this off." : "Off by default. Druzhe asks before each send.",
      off,
    ),
    ...confirm,
    toggle("native-dialog", "Also ask in a system dialog", p.native_dialog, (on) => put({ native_dialog: on }), "Shows each approval in a macOS or Linux dialog too, not only here and on the dashboard."),
    remembered !== undefined
      ? el("a", { className: "flows", href: remembered, target: "_blank", rel: "noopener" }, "Buttons you chose to always allow or always ask ↗")
      : el("p", { className: "note" }, "Buttons you chose to always allow or always ask are listed on the dashboard (druzhe ui), under Approvals."),
  );
}

function agents(p: Permissions): HTMLElement {
  return section(
    "agents",
    "Agents",
    el("p", { className: "note" }, "Read only: looks, reads and navigates, never clicks, types, uploads or runs flows. Off: every tool is refused, and the agent is told why."),
    el(
      "p",
      { className: "note warn" },
      "A convenience, not a lock: agents are told apart by the name they report, and an agent that can run commands on this computer can still use the druzhe command line.",
    ),
    el(
      "ul",
      { className: "rows" },
      ...p.agents.map((a) => {
        const select = el("select", { id: `access-${a.id}`, ariaLabel: `${a.label} access` }, ...ACCESS.map((x) => el("option", { value: x.value, selected: x.value === a.access }, x.label)));
        select.onchange = () => put({ agents: [{ id: a.id, label: a.label, access: select.value as Access }] });
        return el("li", { className: "item" }, el("label", { htmlFor: select.id, className: "item-label" }, a.label), select);
      }),
    ),
  );
}

async function show(key: string): Promise<void> {
  requests.error = "";
  let res: PopupState | { error: string } | undefined;
  try {
    res = await chrome.runtime.sendMessage({ kind: "profile_show", key });
  } catch (e) {
    res = { error: e instanceof Error ? e.message : String(e) };
  }
  if (res === undefined || "error" in res) {
    requests.error = res?.error ?? "The extension’s service worker did not answer.";
    return rerender();
  }
  if (res.revealed?.key === key) shown.set(key, res.revealed.value);
  else requests.error = `Druzhe didn't show ${key}.`;
  render(res);
}

function profileRow(key: string): HTMLElement {
  const value = shown.get(key);
  if (editing === key) {
    const input = el("input", { type: "text", id: `edit-${key}`, ariaLabel: `New value for ${key}`, placeholder: "New value", autocomplete: "off", spellcheck: false });
    const save = (): void => {
      editing = undefined;
      shown.delete(key);
      requests.error = "";
      void requests.send({ kind: "profile_put", key, value: input.value });
    };
    input.onkeydown = (e) => {
      if (e.key === "Enter") save();
    };
    return el(
      "li",
      { className: "item profile" },
      el("code", { className: "item-label" }, key),
      input,
      el("button", { className: "primary small", onclick: save }, "Save"),
      el("button", { className: "ghost small", onclick: () => ((editing = undefined), rerender()) }, "Cancel"),
    );
  }
  if (deleting === key) {
    return el(
      "li",
      { className: "item profile" },
      el("span", { className: "item-label" }, `Delete ${key}?`),
      el("button", { className: "ghost small", onclick: () => ((deleting = undefined), rerender()) }, "Cancel"),
      el(
        "button",
        {
          className: "danger small",
          onclick: () => {
            deleting = undefined;
            shown.delete(key);
            requests.error = "";
            void requests.send({ kind: "profile_delete", key });
          },
        },
        "Delete",
      ),
    );
  }
  return el(
    "li",
    { className: "item profile" },
    el("code", { className: "item-label" }, key),
    el("span", { className: value === undefined ? "value hidden" : "value", ariaLabel: value === undefined ? `${key} hidden` : `${key} value` }, value ?? "••••••"),
    value === undefined
      ? el("button", { className: "ghost small", ariaLabel: `Show ${key}`, onclick: () => void show(key) }, "Show")
      : el("button", { className: "ghost small", ariaLabel: `Hide ${key}`, onclick: () => (shown.delete(key), rerender()) }, "Hide"),
    el("button", { className: "ghost small", ariaLabel: `Edit ${key}`, onclick: () => ((editing = key), rerender()) }, "Edit"),
    el("button", { className: "ghost small", ariaLabel: `Delete ${key}`, onclick: () => ((deleting = key), rerender()) }, "Delete"),
  );
}

function yourData(p: Permissions): HTMLElement {
  const key = el("input", { type: "text", id: "profile-key", placeholder: "key, e.g. phone", ariaLabel: "New profile key", autocomplete: "off", spellcheck: false });
  const value = el("input", { type: "text", id: "profile-value", placeholder: "value", ariaLabel: "New profile value", autocomplete: "off", spellcheck: false });
  const add = (): void => {
    if (key.value.trim() === "") return;
    requests.error = "";
    void requests.send({ kind: "profile_put", key: key.value.trim(), value: value.value });
    key.value = value.value = "";
  };
  return section(
    "your-data",
    "Your data",
    el("p", { className: "note" }, "Values Druzhe types into forms for you. Agents only ever see {{profile.key}}; the value is filled in at the page."),
    p.profile_keys.length > 0 ? el("ul", { className: "rows" }, ...p.profile_keys.map(profileRow)) : el("p", { className: "note" }, "Nothing saved yet."),
    el("div", { className: "add" }, key, value, el("button", { className: "secondary small", onclick: add }, "Add")),
  );
}

function tabs(s: PopupState): HTMLElement {
  return section(
    "tabs",
    "Tabs",
    s.tabs.length > 0
      ? el(
          "ul",
          { className: "rows" },
          ...s.tabs.map((t) => {
            const title = t.title || t.url;
            return el(
              "li",
              { className: "item" },
              icon("globe"),
              el("span", { className: "item-label" }, title),
              el("span", { className: `badge ${t.owner === "agent" ? "agent" : "user"}` }, t.owner === "agent" ? "Agent" : "You"),
              requests.act("×", "ghost small remove", { kind: "remove_tab", tabId: t.id }, false, t.owner === "agent" ? `Close ${title}` : `Release ${title}`),
            );
          }),
        )
      : el("p", { className: "note" }, "No tabs attached. Druzhe opens its own, or attach one from the side panel."),
    toggle("any-tab", "Any tab", s.anyTab, (on) => void requests.send({ kind: "set_any_tab", value: on }), "Druzhe can read and act in every tab you have open", true),
  );
}

/** Keeps what the user typed, and the focus, across a re-render. */
function replaceKeeping(main: HTMLElement, nodes: Node[]): void {
  const typed = new Map([...main.querySelectorAll("input[type=text]")].map((i) => [i.id, (i as HTMLInputElement).value]));
  const focused = main.contains(document.activeElement) ? document.activeElement?.id : undefined;
  main.replaceChildren(...nodes);
  for (const [id, v] of typed) {
    const i = document.getElementById(id);
    if (i instanceof HTMLInputElement && i.value === "") i.value = v;
  }
  if (focused) document.getElementById(focused)?.focus();
}

function render(s: PopupState): void {
  last = s;
  const m = view(s);
  header(m);
  const nodes: Node[] = [el("h1", {}, "Permissions")];
  const p = s.permissions;
  if (s.status !== "connected") {
    nodes.push(el("p", { className: "lead" }, "Druzhe isn't connected. Its settings load once it is; tabs work now."));
  } else if (p === undefined) {
    nodes.push(el("p", { className: "lead" }, "Loading settings from Druzhe…"));
    if (!asked) {
      asked = true;
      void requests.send({ kind: "settings_get" });
    }
  }
  if (s.permissionsError !== undefined) nodes.push(el("p", { className: "error", role: "alert" }, s.permissionsError));
  if (p !== undefined) {
    nodes.push(
      approvals(p, s.dashboardUrl),
      agents(p),
      section(
        "sites",
        "Sites",
        el("p", { className: "note" }, "Empty: Druzhe may open any site. Otherwise only these: example.com, *.example.com, or https://example.com:8443."),
        listEditor("allowlist", p.sites, "example.com", "Any site.", (next) => put({ sites: next })),
      ),
      section(
        "folders",
        "Folders",
        el("p", { className: "note" }, "Uploads only read files from these folders. Never your whole home folder, a hidden folder or Druzhe's own."),
        listEditor("upload-dirs", p.upload_dirs, "~/Documents/cv", "None: every upload is refused until you add a folder.", (next) => put({ upload_dirs: next })),
      ),
      yourData(p),
    );
  }
  nodes.push(tabs(s), requests.errorLine());
  replaceKeeping($("body"), nodes);
}

void requests.send({ kind: "get_state" });
