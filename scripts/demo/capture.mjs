// The demo capture behind scripts/demo/capture.sh. One real run, filmed:
//   - Chrome for Testing, headless at 1920×1080, the fixture site mapped to larchwick.test;
//   - headless `claude -p --model sonnet` whose only tools are druzhe's (isolated config, data
//     and runtime dirs, its own strict MCP config), Druzhe's overlay on;
//   - a CDP screencast of every page tab (the dock, cursor and ring included), plus each
//     pointer and focus event the page sees, for where the camera zooms;
//   - the host's stream-json, for the MCP tool-call log;
//   - a fake extension on the daemon's relay socket: it receives the real `confirm_ask` and
//     `run_step`s and approves after APPROVE_MS, so the confirmation is filmed; the native
//     dialog is a stub that never answers.
// Then the build step turns the raw logs into .cache/demo/<run>/manifest.json (see
// video/src/footage.ts) and panel.png: extension/dist/sidepanel.html fed the run's state.
//
//   node scripts/demo/capture.mjs                  # capture and build
//   node scripts/demo/capture.mjs --build <run>    # build again from a run's raw logs
import { spawn, spawnSync } from "node:child_process";
import { createInterface } from "node:readline";
import {
  chmodSync, existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync,
} from "node:fs";
import { createServer, request } from "node:http";
import { createServer as createHttpsServer } from "node:https";
import { createConnection } from "node:net";
import { basename, dirname, extname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const repo = resolve(dirname(fileURLToPath(import.meta.url)), "../..");
const W = 1920;
const H = 1080;
const HOST = "larchwick.test";
const SITE = `http://${HOST}`;
const APPROVE_MS = 3000;
// Screencast frames kept per second at most: the video plays the run at 1×, 30 fps.
const MAX_FPS = 30;
// Idle waits (the host thinking, the page still) are cut down to this many seconds.
const IDLE = 0.4;
const PANEL_W = 400;
// The Hold scene shows the panel at 1.6× in a 952 px tall stage.
const PANEL_H_MAX = 560;
// Exactly what the terminal scene shows: druzhe's MCP instructions name the profile keys.
const PROMPT = `Book a lakeside cabin on ${HOST} for 2 guests this weekend, Fri to Sun, under $200 a `
  + "night. Use my details and the card on file.";
const PROFILE = { full_name: "Dana Whitfield", email: "dana.whitfield@example.com", phone: "+1 503 555 0148" };

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const readJson = (dir, f) => JSON.parse(readFileSync(join(dir, f), "utf8"));
// Short: the daemon socket lives under it and must fit in sun_path.
const h = mkdtempSync("/tmp/bgd.");
const children = [];
// Whatever happens, nothing this started outlives it.
process.on("exit", () => {
  for (const c of children) if (c.exitCode === null) c.kill();
  rmSync(h, { recursive: true, force: true });
});
process.on("SIGINT", () => process.exit(130));
let t0 = performance.now();
const now = () => +((performance.now() - t0) / 1000).toFixed(3);
const log = (m) => console.log(`[capture ${now().toFixed(1)}s] ${m}`);

function chromePath() {
  if (process.env.CHROME_PATH) return process.env.CHROME_PATH;
  const common = spawnSync("git", ["rev-parse", "--git-common-dir"], { cwd: repo, encoding: "utf8" }).stdout.trim();
  for (const root of [repo, ...(common ? [resolve(repo, common, "..")] : [])]) {
    const base = join(root, ".cache/chrome/chrome");
    if (!existsSync(base)) continue;
    for (const v of readdirSync(base).sort().reverse()) {
      for (const p of [
        join(base, v, "chrome-mac-arm64/Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing"),
        join(base, v, "chrome-mac-x64/Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing"),
        join(base, v, "chrome-linux64/chrome"),
      ]) if (existsSync(p)) return p;
    }
  }
  throw new Error("no Chrome: set CHROME_PATH or run scripts/e2e.sh once");
}

/** Headless Chrome on `profile` and a flat CDP client on its browser target. */
async function launchChrome(profile, args = []) {
  const proc = spawn(chromePath(), [
    "--headless=new", "--no-sandbox", "--disable-gpu", "--no-first-run", "--hide-scrollbars",
    "--force-color-profile=srgb", `--window-size=${W},${H}`, "--remote-debugging-port=0",
    `--user-data-dir=${profile}`, ...args, "about:blank",
  ], { stdio: "ignore" });
  children.push(proc);
  let port;
  for (let i = 0; i < 100 && !port; i++) {
    await sleep(100);
    try { port = readFileSync(join(profile, "DevToolsActivePort"), "utf8").split("\n")[0]; } catch {}
  }
  if (!port) throw new Error("Chrome did not open a debug port");
  const { webSocketDebuggerUrl } = await (await fetch(`http://127.0.0.1:${port}/json/version`)).json();
  const ws = new WebSocket(webSocketDebuggerUrl);
  await new Promise((r) => ws.addEventListener("open", r, { once: true }));
  let seq = 0;
  const pending = new Map();
  ws.addEventListener("message", (e) => {
    const m = JSON.parse(e.data);
    if (!m.id || !pending.has(m.id)) return;
    const { ok, fail } = pending.get(m.id);
    pending.delete(m.id);
    m.error ? fail(new Error(`${m.error.message}`)) : ok(m.result);
  });
  const send = (method, params = {}, sessionId) => new Promise((ok, fail) => {
    const id = ++seq;
    pending.set(id, { ok, fail });
    ws.send(JSON.stringify({ id, method, params, ...(sessionId && { sessionId }) }));
  });
  return { ws, send, close: () => { ws.close(); proc.kill(); } };
}

/** The site as the host would type it: `/` is the cabins home, over http and https (self-signed;
 *  Chrome ignores the certificate), everything proxied to the fixture server on `port`. */
async function front(port) {
  spawnSync("openssl", ["req", "-x509", "-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:prime256v1", "-nodes",
    "-days", "1", "-subj", `/CN=${HOST}`, "-keyout", join(h, "key.pem"), "-out", join(h, "cert.pem")], { stdio: "ignore" });
  const handle = (req, res) => {
    if (req.url === "/") return res.writeHead(302, { location: "/cabins/" }).end();
    const up = request({ port, path: req.url, method: req.method, headers: req.headers }, (r) => {
      res.writeHead(r.statusCode, r.headers);
      r.pipe(res);
    });
    up.on("error", () => res.writeHead(502).end());
    req.pipe(up);
  };
  const servers = [createServer(handle),
    createHttpsServer({ key: readFileSync(join(h, "key.pem")), cert: readFileSync(join(h, "cert.pem")) }, handle)];
  await Promise.all(servers.map((s) => new Promise((r) => s.listen(0, "127.0.0.1", r))));
  return { http: servers[0].address().port, https: servers[1].address().port,
    close: () => servers.forEach((s) => s.close()) };
}

// ---- capture: the host run, filmed; raw logs into `out` ------------------------------------
async function capture(out) {
  mkdirSync(join(out, "frames"), { recursive: true });
  for (const d of ["c", "d", "r", "bin", "work"]) mkdirSync(join(h, d));

  const fixtures = spawn("python3", [join(repo, "scripts/fixture_server.py"), "0"], {
    env: { ...process.env, POST_LOG: join(out, "posts.jsonl") }, stdio: ["ignore", "pipe", "inherit"],
  });
  children.push(fixtures);
  const fixtureUrl = await new Promise((ok) => createInterface({ input: fixtures.stdout }).once("line", ok));
  const site = await front(new URL(fixtureUrl).port);

  // Isolated druzhe: config, profile, dialog stub, MCP config.
  const profileDir = join(h, "p");
  writeFileSync(join(h, "c/config.toml"),
    `[chrome]\nmode = "direct"\nuser_data_dir = "${profileDir}"\noverlay = true\n[guard]\nconfirm_timeout_secs = 90\n`);
  writeFileSync(join(h, "c/profile.toml"), Object.entries(PROFILE)
    .map(([k, v]) => `${k} = { value = ${JSON.stringify(v)}, origins = ["${HOST}"] }\n`).join(""));
  // The native dialog never answers: the approval comes from the relay below.
  for (const d of ["osascript", "zenity"]) {
    writeFileSync(join(h, "bin", d), "#!/bin/sh\nsleep 600\necho 'button returned:Deny'\nexit 1\n");
    chmodSync(join(h, "bin", d), 0o755);
  }
  const druzhe = spawnSync("sh", ["-c", "command -v druzhe"], { encoding: "utf8" }).stdout.trim();
  const druzheEnv = {
    PATH: `${h}/bin:${process.env.PATH}`, BAGENT_CONFIG_DIR: `${h}/c`, BAGENT_DATA_DIR: `${h}/d`,
    BAGENT_RUNTIME_DIR: `${h}/r`, BAGENT_FETCHIRA: "druzhe-no-such-fetchira",
  };
  writeFileSync(join(h, "mcp.json"), JSON.stringify({ mcpServers: { druzhe: { command: druzhe, args: ["mcp"], env: druzheEnv } } }));

  const chrome = await launchChrome(profileDir, [`--host-resolver-rules=MAP ${HOST}:80 127.0.0.1:${site.http}, MAP ${HOST}:443 127.0.0.1:${site.https}`,
    "--ignore-certificate-errors"]);
  const { send } = chrome;

  // Recorder: every page tab, from the moment it exists. In the page's main world, pointer and
  // focus events, for where the camera looks.
  const WATCH = `(() => {
    if (window.__demoWatch) return; window.__demoWatch = 1;
    const report = (k, el, x, y) => { try {
      const r = el && el.getBoundingClientRect ? el.getBoundingClientRect() : null;
      const f = el && el.closest && el.closest('form');
      const b = f && f.getBoundingClientRect();
      const label = ((el && (el.getAttribute('aria-label') || el.innerText || el.value || el.id)) || '').trim().slice(0, 60);
      window.__demoCap(JSON.stringify({ k, label, tag: el && el.tagName,
        x: x ?? (r ? r.x + r.width / 2 : 0), y: y ?? (r ? r.y + r.height / 2 : 0),
        form: b && { x0: b.left, y0: b.top, x1: b.right, y1: b.bottom } }));
    } catch {} };
    addEventListener('pointerdown', (e) => report('down', e.target, e.clientX, e.clientY), true);
    addEventListener('click', (e) => { if (!e.clientX && !e.clientY) report('click', e.target); }, true);
    addEventListener('focusin', (e) => report('focus', e.target), true);
  })()`;
  const targets = new Map(); // targetId -> { session, urls: [{ t, url }] }
  const bySession = new Map();
  const frames = []; // { file, t, target, w, h }
  const events = []; // { t, target, k, x, y, label, tag }
  const lastKept = new Map();
  let recording = true;

  chrome.ws.addEventListener("message", (e) => {
    const m = JSON.parse(e.data);
    const p = m.params;
    if (m.method === "Target.targetCreated" && p.targetInfo.type === "page") void watch(p.targetInfo);
    if (m.method === "Target.targetInfoChanged" && targets.has(p.targetInfo.targetId)) {
      const tg = targets.get(p.targetInfo.targetId);
      if (tg.urls.at(-1)?.url !== p.targetInfo.url) tg.urls.push({ t: now(), url: p.targetInfo.url });
    }
    if (m.method === "Page.screencastFrame") {
      const target = bySession.get(m.sessionId);
      void send("Page.screencastFrameAck", { sessionId: p.sessionId }, m.sessionId).catch(() => {});
      const t = now();
      if (!recording || t - (lastKept.get(target) ?? -1) < 1 / MAX_FPS) return;
      lastKept.set(target, t);
      const file = `frames/${String(frames.length).padStart(5, "0")}.jpg`;
      writeFileSync(join(out, file), Buffer.from(p.data, "base64"));
      frames.push({ file, t, target, w: p.metadata.deviceWidth, h: p.metadata.deviceHeight });
    }
    if (m.method === "Runtime.bindingCalled" && p.name === "__demoCap") {
      events.push({ t: now(), target: bySession.get(m.sessionId), ...JSON.parse(p.payload) });
    }
  });

  async function watch(info) {
    if (targets.has(info.targetId) || !recording) return;
    const tg = { session: null, urls: [{ t: now(), url: info.url }] };
    targets.set(info.targetId, tg);
    const { sessionId } = await send("Target.attachToTarget", { targetId: info.targetId, flatten: true });
    tg.session = sessionId;
    bySession.set(sessionId, info.targetId);
    const s = (method, params) => send(method, params, sessionId).catch((err) => log(`${method}: ${err.message}`));
    // The window is sized to the viewport we film, not the other way round.
    const { windowId } = await send("Browser.getWindowForTarget", { targetId: info.targetId });
    const inner = (await s("Runtime.evaluate", { expression: "[outerHeight, innerHeight]", returnByValue: true }))?.result.value;
    if (inner) await s("Browser.setWindowBounds", { windowId, bounds: { width: W, height: H + inner[0] - inner[1] } });
    await s("Page.enable");
    await s("Runtime.enable");
    await s("Runtime.addBinding", { name: "__demoCap" });
    await s("Page.addScriptToEvaluateOnNewDocument", { source: WATCH });
    await s("Runtime.evaluate", { expression: WATCH });
    await s("Page.startScreencast", { format: "jpeg", quality: 88, maxWidth: W, maxHeight: H, everyNthFrame: 1 });
  }
  await send("Target.setDiscoverTargets", { discover: true });

  // Fake extension on the relay: the real ConfirmAsk and run steps; approve after a pause.
  const relay = { ask: null, askT: null, approveT: null, steps: [], welcome: null };
  async function linkRelay() {
    const sock = join(h, "r/bagent.sock");
    for (let i = 0; i < 600 && !existsSync(sock); i++) await sleep(100);
    const c = createConnection(sock);
    await new Promise((ok, fail) => { c.once("connect", ok); c.once("error", fail); });
    const write = (o) => c.write(`${JSON.stringify(o)}\n`);
    let linked = false;
    createInterface({ input: c }).on("line", (line) => {
      const m = JSON.parse(line);
      if (!linked) {
        linked = true;
        if (!m.success) return log(`relay: extension_link refused: ${line}`);
        return write({ type: "hello", ext_version: "0.3.0" });
      }
      // The relay drops a link that stays silent.
      if (m.type === "ping") write({ type: "pong" });
      if (m.type === "welcome") relay.welcome = m;
      if (m.type === "run_step") relay.steps.push({ t: now(), ...m });
      if (m.type === "confirm_ask" && !relay.ask) {
        relay.ask = m;
        relay.askT = now();
        log(`held: ${m.summary}; approving in ${APPROVE_MS} ms`);
        setTimeout(() => {
          relay.approveT = now();
          write({ type: "confirm_answer", id: m.id, approve: true });
          log("approved");
        }, APPROVE_MS);
      }
    });
    c.on("error", () => {});
    c.on("close", () => log("relay link closed"));
    write({ id: "demo", action: "extension_link" });
    log("relay linked");
    return c;
  }

  // The host run.
  t0 = performance.now();
  log(`host: claude -p --model sonnet · ${PROMPT}`);
  const claude = spawn("claude", [
    "-p", PROMPT, "--model", "sonnet", "--output-format", "stream-json", "--verbose",
    "--mcp-config", join(h, "mcp.json"), "--strict-mcp-config", "--setting-sources", "project",
    "--tools", "", "--allowedTools", "mcp__druzhe__*", "--no-session-persistence",
  ], { cwd: join(h, "work"), stdio: ["ignore", "pipe", "inherit"] });
  children.push(claude);
  const relayConn = linkRelay().catch((e) => log(`relay: ${e.message}`));
  const stream = [];
  let answer = "";
  createInterface({ input: claude.stdout }).on("line", (line) => {
    if (!line.startsWith("{")) return;
    const ev = JSON.parse(line);
    stream.push({ t: now(), ev });
    for (const b of ev.message?.content ?? []) {
      if (b.type === "tool_use") log(`→ ${b.name} ${JSON.stringify(b.input).slice(0, 100)}`);
    }
    if (ev.type === "result") answer = ev.result ?? "";
  });
  const code = await new Promise((r) => claude.on("exit", r));
  log(`host exited ${code}: ${answer.replace(/\s+/g, " ").slice(0, 200)}`);
  // The confirmation page, a little longer.
  await sleep(1500);
  recording = false;
  for (const tg of targets.values()) if (tg.session) await send("Page.stopScreencast", {}, tg.session).catch(() => {});
  const end = now();
  (await relayConn)?.destroy();
  spawnSync(druzhe, ["stop"], { env: { ...process.env, ...druzheEnv }, stdio: "ignore" });
  chrome.close();
  site.close();
  fixtures.kill();

  writeFileSync(join(out, "host.jsonl"), stream.map((s) => JSON.stringify(s)).join("\n"));
  writeFileSync(join(out, "run.json"), JSON.stringify({ prompt: PROMPT, answer, exit: code, end, frames,
    urls: Object.fromEntries([...targets].map(([k, v]) => [k, v.urls])) }, null, 2));
  writeFileSync(join(out, "relay.json"), JSON.stringify(relay, null, 2));
  writeFileSync(join(out, "events.json"), JSON.stringify(events, null, 2));
}

// ---- build: manifest.json and panel.png from a run's raw logs -------------------------------

/** The MCP tool calls in the host's stream-json, each with a one-line result made of its own
 *  parts: the step statuses, then the page it ended on (its title, else its address). */
function toolLog(jsonl) {
  const calls = new Map();
  const tools = [];
  for (const line of jsonl.split("\n").filter(Boolean)) {
    const { t, ev } = JSON.parse(line);
    for (const b of ev.message?.content ?? []) {
      if (ev.type === "assistant" && b.type === "tool_use") {
        const entry = { t, name: b.name.replace(/^mcp__druzhe__/, ""), args: b.input ?? {} };
        calls.set(b.id, entry);
        tools.push(entry);
      }
      if (ev.type === "user" && b.type === "tool_result" && calls.has(b.tool_use_id)) {
        calls.get(b.tool_use_id).done = t;
        const text = typeof b.content === "string" ? b.content
          : (b.content ?? []).filter((x) => x.type === "text").map((x) => x.text).join("\n");
        const [head, page = ""] = text.split(/<<<UNTRUSTED-\w+ /);
        const statuses = head.split("\n").map((l) => l.trim()).filter((l) => l && !l.startsWith("current tab id="));
        const oks = statuses.filter((l) => /^(\d+: )?ok\b/.test(l)).length;
        const status = oks > 1 && oks === statuses.length ? `${oks} steps ok`
          : oks === 1 && statuses.length === 1 ? "ok" : statuses.join("; ");
        let where = page.match(/^title: (.+)$/m)?.[1];
        if (!where && page) {
          try {
            const u = new URL(page.match(/source="([^"]+)"/)[1]);
            where = u.host + u.pathname;
          } catch {}
        }
        const result = [status, where].filter(Boolean).join(" · ");
        calls.get(b.tool_use_id).result = result.length > 120 ? `${result.slice(0, 119)}…` : result;
      }
    }
  }
  return tools;
}
async function build(out) {
  const run = readJson(out, "run.json");
  const relay = readJson(out, "relay.json");
  const events = readJson(out, "events.json");
  const tools = toolLog(readFileSync(join(out, "host.jsonl"), "utf8"));
  if (!relay.ask || !relay.approveT) throw new Error("the run never reached the held booking");
  // The agent's tab: the one that showed the cabin site.
  const main = Object.keys(run.urls).find((k) => run.urls[k].some((u) => u.url.includes(`${HOST}/cabins`)));
  if (!main) throw new Error("no tab ever showed the cabin site");
  const urls = run.urls[main];
  const at = (part) => urls.find((u) => u.url.includes(part))?.t;
  const mine = run.frames.filter((f) => f.target === main);
  const siteFrom = at(`${HOST}/cabins`);
  // The cut to the form: its first frame painted after the address changed, not the last of the cabin page.
  const formFrom = mine.find((f) => f.t > at("book.html") + 0.1)?.t ?? at("book.html");
  const confirmedAt = at("confirmed.html") ?? relay.approveT + 1;
  const holdT = relay.askT;

  // The held click: the last press on Confirm and pay before the ask.
  const press = events.filter((e) => e.target === main && e.t <= holdT + 0.5 && /confirm and pay/i.test(e.label)).pop();
  if (!press) throw new Error("no press on Confirm and pay was seen");
  // The fills and the press can be one batch: the hold starts just before the press.
  const holdFrom = +(press.t - 0.3).toFixed(3);
  // What plays of [from, to]: each tool call that acts (the page moves only while one runs,
  // plus a second to settle; reads and snapshots leave it still) and the first IDLE s of
  // each wait between them, so every cut falls where the page and cursor are still.
  const r3 = (x) => +x.toFixed(3);
  const keep = (from, to) => {
    const busy = tools.filter((c) => !/^(read|snapshot|tabs|flow_|web_)/.test(c.name)).map((c) => [c.t - 0.2, (c.done ?? c.t) + 1]).filter(([a, b]) => b > from && a < to)
      .map(([a, b]) => [Math.max(a, from), Math.min(b, to)]).sort((x, y) => x[0] - y[0]);
    const out = [];
    const push = (a, b) => (out.length && a - out.at(-1).to < 0.05 ? (out.at(-1).to = Math.max(out.at(-1).to, b))
      : out.push({ from: a, to: b }));
    let c = from;
    for (const [a, b] of busy) {
      if (a > c) push(c, Math.min(a, c + IDLE));
      if (b > c) push(Math.max(a, c), b);
      c = Math.max(c, b);
    }
    if (to > c) push(c, Math.min(to, c + IDLE));
    return out.map((r) => ({ from: r3(r.from), to: r3(r.to) }));
  };
  // One zoom per scene, framing the forms (else the presses) on one page: the search box on the
  // home page (easing out over the results), then the booking form with its Confirm and pay
  // (held on into the hold scene). The search is a quick batch, so its zoom leads in early.
  const zoomOn = (from, to, until, lead) => {
    const pts = events.filter((e) => e.target === main && e.t >= from && e.t <= to && e.x > 0);
    if (!pts.length) return null;
    const forms = pts.filter((e) => e.form).map((e) => e.form);
    const boxes = forms.length ? forms.map((b) => ({ ...b, pad: 80 })) : pts.map((e) => ({ x0: e.x, x1: e.x, y0: e.y, y1: e.y, pad: 300 }));
    const x0 = Math.min(...boxes.map((b) => b.x0 - b.pad));
    const x1 = Math.max(...boxes.map((b) => b.x1 + b.pad));
    const y0 = Math.min(...boxes.map((b) => b.y0 - b.pad));
    const y1 = Math.max(...boxes.map((b) => b.y1 + b.pad));
    const zoom = Math.min(1.8, Math.max(1.2, Math.min(W / (x1 - x0), H / (y1 - y0))));
    const start = Math.max(from, pts[0].t - lead);
    return { from: r3(start), to: r3(Math.min(until, Math.max(pts.at(-1).t + 0.7, start + 2.6))),
      x: Math.round((x0 + x1) / 2), y: Math.round((y0 + y1) / 2), zoom: +zoom.toFixed(2) };
  };
  const leftHome = urls.find((u) => u.t > siteFrom)?.t ?? formFrom;
  const zooms = [zoomOn(siteFrom, leftHome, leftHome + 0.8, 2.5), zoomOn(formFrom, press.t, relay.approveT, 1.5)]
    .filter(Boolean);

  // The side panel at the hold: the real sidepanel page, fed the run's ConfirmAsk and steps.
  const extDir = join(repo, "extension/dist");
  const types = { ".html": "text/html", ".css": "text/css", ".js": "text/javascript", ".svg": "image/svg+xml",
    ".png": "image/png", ".woff2": "font/woff2", ".json": "application/json" };
  const ext = createServer((req, res) => {
    const file = join(extDir, decodeURIComponent(new URL(req.url, "http://x").pathname));
    if (!file.startsWith(extDir) || !existsSync(file)) return res.writeHead(404).end();
    res.writeHead(200, { "content-type": types[extname(file)] ?? "application/octet-stream" }).end(readFileSync(file));
  });
  await new Promise((r) => ext.listen(0, "127.0.0.1", r));
  const a = relay.ask;
  const version = readJson(extDir, "manifest.json").version;
  const bookUrl = urls.find((u) => u.url.includes("book.html"))?.url ?? `${SITE}/cabins/book.html`;
  const steps = relay.steps.filter((s) => s.t <= holdT + 0.5);
  const state = {
    status: "connected", version, mode: relay.welcome?.mode ?? "mcp",
    tabs: [{ id: 1, title: "Larchwick · Book", url: bookUrl, owner: "agent" }], attached: 1, anyTab: false,
    approvals: [{ id: a.id, summary: a.summary, origin: a.origin, reason: a.reason, keys: a.keys ?? [],
      expiresAt: a.expires_at, ...(a.sending && { sending: a.sending }) }],
    attention: [], takeover: [],
    ...(steps.length > 0 && { run: { taskId: steps[0].task_id, count: steps.length, tabId: 1, stopping: false,
      steps: steps.slice(-30).map((s) => ({ summary: s.summary, status: s.status, tabId: 1, ts: s.ts_ms })) } }),
  };
  const shim = `window.chrome = {
    runtime: { sendMessage: async () => (${JSON.stringify(state)}), onMessage: { addListener() {} } },
    tabs: { query: async () => [{ id: 1 }], onActivated: { addListener() {} } } };`;
  const chrome = await launchChrome(join(h, "panel"));
  try {
    const { targetId } = await chrome.send("Target.createTarget", { url: "about:blank" });
    const { sessionId } = await chrome.send("Target.attachToTarget", { targetId, flatten: true });
    const pg = (method, params) => chrome.send(method, params, sessionId);
    const js = async (expression) => (await pg("Runtime.evaluate", { expression, returnByValue: true, awaitPromise: true })).result.value;
    await pg("Page.enable");
    await pg("Emulation.setDeviceMetricsOverride", { width: PANEL_W, height: PANEL_H_MAX, deviceScaleFactor: 2, mobile: false });
    await pg("Page.addScriptToEvaluateOnNewDocument", { source: shim });
    await pg("Page.navigate", { url: `http://127.0.0.1:${ext.address().port}/sidepanel.html` });
    for (let i = 0; i < 50 && !(await js("!!document.getElementById('approve')")); i++) await sleep(100);
    await js("document.fonts.ready.then(() => true)");
    // Deny has focus in the real panel too; blur it so no focus ring sits in the shot.
    await js("document.activeElement?.blur()");
    const rect = (sel) => js(`(() => { const b = document.querySelector(${JSON.stringify(sel)})?.getBoundingClientRect();
      return b && { x: +b.x.toFixed(1), y: +b.y.toFixed(1), w: +b.width.toFixed(1), h: +b.height.toFixed(1) }; })()`);
    const preview = await rect("section.sending");
    const approve = await rect("#approve");
    if (!preview || !approve) throw new Error(`the panel showed no preview or Approve: ${await js("document.body.innerText")}`);
    if (approve.y + approve.h > PANEL_H_MAX) throw new Error(`Approve is below the panel's ${PANEL_H_MAX} px`);
    const { data } = await pg("Page.captureScreenshot", { format: "png" });
    writeFileSync(join(out, "panel.png"), Buffer.from(data, "base64"));

    const size = mine[0]?.w ? { width: mine[0].w, height: mine[0].h } : { width: W, height: H };
    const manifest = {
      source: `scripts/demo/capture.sh ${basename(out)}: claude -p --model sonnet + druzhe on fixtures/sites/cabins (${HOST})`,
      ...size,
      // The address each frame showed: the tab's last URL change by then.
      frames: mine.map(({ file, t }) => ({ file, t, url: urls.filter((u) => u.t <= t).at(-1)?.url ?? urls[0].url })),
      host: "claude",
      prompt: run.prompt,
      tools,
      segments: {
        agent: { from: siteFrom, to: formFrom, keep: keep(siteFrom, formFrom) },
        form: { from: formFrom, to: holdFrom, keep: keep(formFrom, holdFrom) },
        hold: { from: holdFrom, to: relay.approveT },
        confirmed: { from: relay.approveT, to: Math.min(run.end, +(confirmedAt + 3).toFixed(3)) },
      },
      zooms,
      hold: {
        t: holdT, x: Math.round(press.x), y: Math.round(press.y),
        panel: { file: "panel.png", width: PANEL_W, height: PANEL_H_MAX, preview,
          approve: { x: +(approve.x + approve.w / 2).toFixed(1), y: +(approve.y + approve.h / 2).toFixed(1) } },
      },
    };
    writeFileSync(join(out, "manifest.json"), JSON.stringify(manifest, null, 2));
    const posts = existsSync(join(out, "posts.jsonl")) ? readFileSync(join(out, "posts.jsonl"), "utf8").trim().split("\n").length : 0;
    log(`${mine.length} frames, ${tools.length} tool calls, ${posts} POST(s), held at ${holdT}s → ${out}`);
  } finally {
    chrome.close();
    ext.close();
  }
}

const i = process.argv.indexOf("--build");
let code = 0;
try {
  if (i > 0) {
    await build(resolve(process.argv[i + 1]));
  } else {
    const out = join(repo, ".cache/demo", new Date().toISOString().slice(0, 19).replace(/[T:]/g, "-"));
    await capture(out);
    await build(out);
  }
} catch (e) {
  console.error(e);
  code = 1;
}
// Chrome writes to its profile while it shuts down: wait for every child before removing it.
await Promise.all(children.filter((c) => c.exitCode === null && c.signalCode === null)
  .map((c) => new Promise((r) => { c.once("exit", r); c.kill(); })));
rmSync(h, { recursive: true, force: true });
process.exit(code);
