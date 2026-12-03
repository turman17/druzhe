// Placeholder footage until the real cabin capture (scripts/demo/capture.sh) lands: drives
// fixtures/sites/editor in headless Chrome over CDP with Druzhe's real overlay (dock, cursor,
// ring) injected, and writes the same footage folder the capture step must produce
// (see src/footage.ts) to video/out/placeholder/.
import { spawn } from "node:child_process";
import { existsSync, mkdirSync, readFileSync, rmSync, writeFileSync, readdirSync } from "node:fs";
import { createServer } from "node:http";
import { tmpdir } from "node:os";
import { dirname, extname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const repo = resolve(here, "../..");
const out = resolve(here, "../out/placeholder");
const W = 1920;
const H = 1080;

function chromePath() {
  if (process.env.CHROME_PATH) return process.env.CHROME_PATH;
  const cft = join(repo, ".cache/chrome/chrome");
  if (existsSync(cft)) {
    for (const d of readdirSync(cft)) {
      const p = join(cft, d, "chrome-mac-arm64/Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing");
      if (existsSync(p)) return p;
    }
  }
  return "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome";
}

// Static server for fixtures/sites and the placeholder panel page.
const types = { ".html": "text/html", ".css": "text/css", ".js": "text/javascript", ".svg": "image/svg+xml" };
const server = createServer((req, res) => {
  const path = decodeURIComponent(new URL(req.url, "http://x").pathname);
  const file = path.startsWith("/_video/") ? join(here, "../placeholder", path.slice(8))
    : path.startsWith("/_ext/") ? join(repo, "extension/static", path.slice(6))
    : join(repo, "fixtures/sites", path);
  if (req.method !== "GET" || !existsSync(file)) {
    res.writeHead(req.method === "GET" ? 404 : 501).end();
    return;
  }
  res.writeHead(200, { "content-type": types[extname(file)] ?? "application/octet-stream" });
  res.end(readFileSync(file));
});
await new Promise((r) => server.listen(0, "127.0.0.1", r));
const origin = `http://127.0.0.1:${server.address().port}`;

const profile = join(tmpdir(), `druzhe-video-${process.pid}`);
const chrome = spawn(chromePath(), [
  "--headless=new", "--remote-debugging-port=0", `--user-data-dir=${profile}`,
  "--no-first-run", "--hide-scrollbars", "--force-color-profile=srgb", "about:blank",
], { stdio: "ignore" });
let port;
for (let i = 0; i < 100 && !port; i++) {
  await new Promise((r) => setTimeout(r, 100));
  try { port = readFileSync(join(profile, "DevToolsActivePort"), "utf8").split("\n")[0]; } catch {}
}
const { webSocketDebuggerUrl } = await (await fetch(`http://127.0.0.1:${port}/json/version`)).json();
const ws = new WebSocket(webSocketDebuggerUrl);
await new Promise((r) => ws.addEventListener("open", r, { once: true }));
let seq = 0;
const pending = new Map();
ws.addEventListener("message", (e) => {
  const m = JSON.parse(e.data);
  if (m.id && pending.has(m.id)) {
    const { ok, fail } = pending.get(m.id);
    pending.delete(m.id);
    m.error ? fail(new Error(m.error.message)) : ok(m.result);
  }
});
const send = (method, params = {}, sessionId) => new Promise((ok, fail) => {
  const id = ++seq;
  pending.set(id, { ok, fail });
  ws.send(JSON.stringify({ id, method, params, sessionId }));
});

const { targetId } = await send("Target.createTarget", { url: "about:blank" });
const { sessionId } = await send("Target.attachToTarget", { targetId, flatten: true });
const page = (method, params) => send(method, params, sessionId);
await page("Page.enable");
await page("Emulation.setDeviceMetricsOverride", { width: W, height: H, deviceScaleFactor: 1, mobile: false });
const overlay = readFileSync(join(repo, "crates/page/src/overlay/overlay.js"), "utf8");
await page("Page.addScriptToEvaluateOnNewDocument", { source: overlay });
const js = async (expression) =>
  (await page("Runtime.evaluate", { expression, awaitPromise: true, returnByValue: true })).result.value;
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

rmSync(out, { recursive: true, force: true });
mkdirSync(join(out, "frames"), { recursive: true });

// Frames: CDP screencast, timestamped from the run start, as the real capture records them.
const t0 = performance.now();
const now = () => +((performance.now() - t0) / 1000).toFixed(3);
const frames = [];
ws.addEventListener("message", (e) => {
  const m = JSON.parse(e.data);
  if (m.method !== "Page.screencastFrame") return;
  const file = `frames/${String(frames.length).padStart(5, "0")}.png`;
  writeFileSync(join(out, file), Buffer.from(m.params.data, "base64"));
  frames.push({ file, t: now() });
  page("Page.screencastFrameAck", { sessionId: m.params.sessionId });
});
await page("Page.startScreencast", { format: "png", maxWidth: W, maxHeight: H, everyNthFrame: 1 });

const tools = [];
const log = (name, args, result) => tools.push({ t: now(), name, args, result });
const box = (sel) => js(`(() => { const b = document.querySelector(${JSON.stringify(sel)}).getBoundingClientRect();
  return { x: b.x, y: b.y, w: b.width, h: b.height }; })()`);
const focus = [];
async function point(sel, caption, zoom) {
  const r = await box(sel);
  focus.push({ t: now(), x: r.x + r.w / 2, y: r.y + r.h / 2, zoom });
  const ms = await js(`__bagentOverlay.point(${JSON.stringify(r)}, ${JSON.stringify(caption)})`);
  await sleep(ms + 250);
  return r;
}
async function click(sel, caption, zoom) {
  const r = await point(sel, caption, zoom);
  const x = r.x + r.w / 2, y = r.y + r.h / 2;
  await js("__bagentOverlay.ripple()");
  for (const type of ["mousePressed", "mouseReleased"])
    await page("Input.dispatchMouseEvent", { type, x, y, button: "left", clickCount: 1 });
  await sleep(500);
}
async function type(sel, text, caption, zoom) {
  await click(sel, caption, zoom);
  for (const ch of text) {
    await page("Input.insertText", { text: ch });
    await sleep(28);
  }
  await sleep(300);
}
async function key(k) {
  for (const t of ["keyDown", "keyUp"])
    await page("Input.dispatchKeyEvent", { type: t, key: k, code: k, windowsVirtualKeyCode: k === "Enter" ? 13 : 0 });
}

const url = `${origin}/editor/index.html`;
const title = "A weekend at the lake";
const body = "Two nights in a pine cabin, a canoe at dawn and no signal. Here is what we packed and where we stayed.";
const prompt = "draft a story about our lake weekend and publish it, tags travel and cabins";

await sleep(400);
const agentFrom = now();
await page("Page.navigate", { url });
await sleep(900);
log("navigate", { url }, "Opened New story - Draft");
await js(`__bagentOverlay.say("Reading the page")`);
await sleep(600);
log("snapshot", {}, "12 refs: Title, Story body, Publish (disabled)");
await type("#title", title, "Typing the title", 1.6);
log("type", { ref: "e3", text: title }, "ok");
await type("#body", body, "Typing the story", 1.5);
log("type", { ref: "e4", text: body }, "ok");
const formFrom = now();
await click("#publish", "Clicking Publish", 1.8);
log("click", { ref: "e2" }, "Story preview dialog opened");
await type("#tag-input", "travel", "Adding topics", 1.7);
await key("Enter");
await sleep(200);
for (const ch of "cabins") { await page("Input.insertText", { text: ch }); await sleep(40); }
await key("Enter");
await sleep(500);
log("type", { ref: "e9", text: "travel, cabins" }, "2 topics");
const holdFrom = now();
const pub = await point("#publish-now", "Publishing", 1.6);
await js("__bagentOverlay.ripple()");
const holdT = now();
await js(`__bagentOverlay.waiting("Approve: publish story")`);
log("click", { ref: "e11" }, "held: Publish now sends POST /editor/publish; waiting for approval");
await sleep(2200);
const confirmedFrom = now();
await js(`__bagentOverlay.waiting("")`);
await page("Input.dispatchMouseEvent", { type: "mousePressed", x: pub.x + pub.w / 2, y: pub.y + pub.h / 2, button: "left", clickCount: 1 });
await page("Input.dispatchMouseEvent", { type: "mouseReleased", x: pub.x + pub.w / 2, y: pub.y + pub.h / 2, button: "left", clickCount: 1 });
log("approve", { decision: "approve" }, "approved; Story published");
await sleep(2200);
const end = now();
await page("Page.stopScreencast");

// The side panel at the hold: a stand-in page until the real panel is captured.
await page("Emulation.setDeviceMetricsOverride", { width: 420, height: 490, deviceScaleFactor: 2, mobile: false });
await page("Page.navigate", { url: `${origin}/_video/panel.html` });
await sleep(800);
await js("__bagentOverlay.remove()");
await sleep(100);
const { data } = await page("Page.captureScreenshot", { format: "png" });
writeFileSync(join(out, "panel.png"), Buffer.from(data, "base64"));
const preview = await js(`(() => { const b = document.querySelector("#preview").getBoundingClientRect();
  return { x: b.x, y: b.y, w: b.width, h: b.height }; })()`);
const approve = await box("#approve");

const manifest = {
  source: "placeholder: fixtures/sites/editor",
  width: W,
  height: H,
  frames,
  host: "claude",
  prompt,
  tools,
  segments: {
    agent: { from: agentFrom, to: formFrom },
    form: { from: formFrom, to: holdFrom },
    hold: { from: holdFrom, to: confirmedFrom },
    confirmed: { from: confirmedFrom, to: end },
  },
  focus,
  hold: {
    t: holdT,
    x: pub.x + pub.w / 2,
    y: pub.y + pub.h / 2,
    panel: { file: "panel.png", width: 420, height: 490, preview, approve: { x: approve.x + approve.w / 2, y: approve.y + approve.h / 2 } },
  },
};
writeFileSync(join(out, "manifest.json"), JSON.stringify(manifest, null, 2));
console.log(`placeholder: ${frames.length} frames, ${end}s → ${out}`);

ws.close();
chrome.kill();
server.close();
await sleep(300);
rmSync(profile, { recursive: true, force: true });
