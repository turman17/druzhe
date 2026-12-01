import type { PopupRequest, PopupState } from "./background";

const $ = <T extends HTMLElement>(id: string) => document.getElementById(id) as T;

async function request(req: PopupRequest): Promise<void> {
  const res = (await chrome.runtime.sendMessage(req)) as PopupState | { error: string };
  if ("error" in res) {
    $("error").textContent = res.error;
    return;
  }
  render(res);
}

async function currentTabId(): Promise<number | undefined> {
  const [tab] = await chrome.tabs.query({ active: true, currentWindow: true });
  return tab?.id;
}

async function render(s: PopupState): Promise<void> {
  $("status").textContent =
    s.status !== "open" ? s.status : s.authed ? "connected" : s.paired ? "not verified" : "connected, not paired";
  $("status").dataset.state = s.status;
  $("pair").hidden = s.pairCode === undefined;
  $("code").textContent = s.pairCode ?? "";
  const code = s.pairCode;
  $("matches").onclick = () => {
    $("error").textContent = "";
    if (code !== undefined) request({ kind: "confirm_code", code });
  };
  const port = $<HTMLInputElement>("port");
  if (document.activeElement !== port) port.value = String(s.port);

  const current = await currentTabId();
  $("tab").textContent = s.tabId === undefined ? "none" : s.tabId === current ? `this tab (#${s.tabId})` : `#${s.tabId}`;
  const toggle = $<HTMLButtonElement>("toggle");
  const attachedHere = s.tabId !== undefined && s.tabId === current;
  toggle.textContent = attachedHere ? "Detach this tab" : "Attach this tab";
  toggle.disabled = current === undefined && !attachedHere;
  toggle.onclick = () => {
    $("error").textContent = "";
    request(attachedHere || current === undefined ? { kind: "detach_tab" } : { kind: "attach_tab", tabId: current });
  };
}

$("forget").addEventListener("click", () => {
  $("error").textContent = "";
  request({ kind: "forget_pairing" });
});

$("port-form").addEventListener("submit", (ev) => {
  ev.preventDefault();
  const port = Number($<HTMLInputElement>("port").value);
  if (Number.isInteger(port) && port > 0 && port < 65536) request({ kind: "set_port", port });
});

chrome.runtime.onMessage.addListener((msg: { kind?: string }) => {
  if (msg.kind === "state_changed") request({ kind: "get_state" });
});

request({ kind: "get_state" });
