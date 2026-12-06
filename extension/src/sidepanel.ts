// Side panel: the live run with Stop and Take over, approvals with what will be sent, the last
// recap, the tabs Druzhe may use and a way to the flows library. Renders panelView(state).

import { $, Focus, Requests, approvalKeys, command, el, header, icon, row, settingsButton, updateNotice } from "./dom";
import { panelView, updateLine, type PanelModel, type PopupState, type TabRow } from "./view";

const focus = new Focus();
const requests = new Requests(render);

function run(r: NonNullable<PanelModel["run"]>): HTMLElement {
  return el(
    "section",
    { className: "card run", ariaLabel: "Current task" },
    el("h2", {}, "Now"),
    el("p", { className: "caption" }, r.caption),
    requests.act(r.stopping ? "Stopping…" : "Stop", "danger", { kind: "stop" }, r.stopping),
    el(
      "ol",
      { className: "steps", ariaLabel: `${r.count} ${r.count === 1 ? "step" : "steps"}` },
      ...r.steps.map((s) => {
        const li = el("li", { className: "step" }, el("span", { className: "step-text" }, s.summary), ...(s.status !== undefined ? [el("span", { className: "step-status" }, s.status)] : []));
        li.dataset.tone = s.tone;
        return li;
      }),
    ),
    ...(r.count > r.steps.length ? [el("p", { className: "note" }, `Last ${r.steps.length} of ${r.count} steps`)] : []),
  );
}

function takeover(t: PanelModel["takeover"][number]): HTMLElement {
  return t.on
    ? el(
        "section",
        { className: "card driving", ariaLabel: "Take over" },
        el("p", { className: "summary" }, `You’re driving ${t.title}. Druzhe is paused there.`),
        requests.act("Hand back", "primary", { kind: "takeover", tabId: t.tabId, on: false }),
      )
    : el(
        "div",
        { className: "takeover" },
        requests.act("Take over", "secondary", { kind: "takeover", tabId: t.tabId, on: true }, false, `Take over ${t.title}`),
        el("p", { className: "note" }, "Druzhe pauses on this tab while you drive."),
      );
}

function recap(r: NonNullable<PanelModel["recap"]>): HTMLElement {
  return el(
    "section",
    { className: "card recap", ariaLabel: "Last task" },
    el("h2", {}, "Last task"),
    el("p", { className: "recap-title" }, r.title),
    el("dl", {}, ...r.facts.map(([k, v]) => row(k, v))),
    ...(r.flow !== undefined ? [el("p", { className: "note" }, icon("check"), `Saved as flow ${r.flow}`)] : []),
    ...(r.gif !== undefined ? [el("p", { className: "note" }, "Saved GIF"), command(r.gif)] : []),
  );
}

function tabRow(t: TabRow): HTMLElement {
  return el(
    "li",
    { className: "tab" },
    icon("globe"),
    el("div", { className: "tab-text" }, el("p", { className: "tab-title" }, t.title), el("p", { className: "tab-origin" }, t.host)),
    el("span", { className: `badge ${t.badge === "Agent" ? "agent" : "user"}` }, t.badge),
    requests.act("×", "ghost small remove", { kind: "remove_tab", tabId: t.id }, false, t.remove),
  );
}

function anyTab(on: boolean): HTMLElement {
  const input = el("input", { type: "checkbox", role: "switch", checked: on, id: "any-tab" });
  input.setAttribute("aria-describedby", "any-tab-note");
  input.onchange = () => {
    requests.error = "";
    void requests.send({ kind: "set_any_tab", value: input.checked });
  };
  return el(
    "div",
    { className: "switch" },
    el("label", { htmlFor: "any-tab" }, el("span", { className: "switch-label" }, "Any tab"), input),
    el("p", { className: "note warn", id: "any-tab-note" }, "Druzhe can read and act in every tab you have open"),
  );
}

function tabs(t: NonNullable<PanelModel["tabs"]>, currentTabId?: number): HTMLElement {
  return el(
    "section",
    { className: "tabs" },
    el("h2", {}, "Tabs Druzhe can use"),
    t.rows.length > 0
      ? el("ul", {}, ...t.rows.map(tabRow))
      : el("p", { className: "note" }, "None yet. Druzhe opens its own tabs, or you can attach this one."),
    requests.act("Attach this tab", "secondary", { kind: "attach_tab", tabId: currentTabId ?? -1 }, !t.canAttach),
    anyTab(t.anyTab),
  );
}

function render(s: PopupState, currentTabId?: number): void {
  const m = panelView(s, currentTabId);
  header(m);
  const nodes: Node[] = [];
  if (m.alert !== undefined && m.alert.kind !== "connected") nodes.push(el("section", { className: "alert" }, ...requests.alert(m.alert)));
  if (m.run !== undefined) nodes.push(run(m.run));
  nodes.push(...m.takeover.map(takeover));
  if (m.recap !== undefined) nodes.push(recap(m.recap));
  if (m.tabs !== undefined) nodes.push(tabs(m.tabs, currentTabId));
  if (m.flowsUrl !== undefined) {
    nodes.push(el("a", { className: "flows", href: m.flowsUrl, target: "_blank", rel: "noopener" }, "Flows library: run, schedule, export ↗"));
  }
  focus.replace($("body"), [...updateNotice(updateLine(s.update), requests), ...nodes, requests.errorLine()], m.alert?.kind === "approval" ? m.alert.id : undefined);
}

approvalKeys();
settingsButton(requests);
// The active tab decides what "Attach this tab" and "Take over" mean.
chrome.tabs.onActivated.addListener(() => void requests.send({ kind: "get_state" }));
void requests.send({ kind: "get_state" });
