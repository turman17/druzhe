/* In-memory stand-in for the `druzhe ui` server, used with ?mock=1 and by tests. It is a `fetch`
   replacement over the fixtures in webui/mock/*.json, so the real API client runs unchanged.
   /api/events replays mock/events.json (one step every few seconds) and echoes mutations. */
(function (root, factory) {
  if (typeof module === 'object' && module.exports) module.exports = factory(require('./view.js'));
  else (root.BA = root.BA || {}).mock = factory(root.BA.view);
})(typeof globalThis !== 'undefined' ? globalThis : this, function (view) {
  'use strict';

  const SHOT = '<svg xmlns="http://www.w3.org/2000/svg" width="960" height="600" viewBox="0 0 960 600">'
    + '<rect width="960" height="600" fill="#f4f4f2"/><rect width="960" height="56" fill="#24292f"/>'
    + '<text x="24" y="36" fill="#fff" font-family="sans-serif" font-size="18">greenhouse · Acme Corp</text>'
    + '<text x="24" y="104" fill="#111" font-family="sans-serif" font-size="26">Senior Platform Engineer</text>'
    + '<rect x="24" y="140" width="420" height="36" rx="4" fill="#fff" stroke="#bbb"/>'
    + '<rect x="24" y="196" width="420" height="36" rx="4" fill="#fff" stroke="#bbb"/>'
    + '<rect x="24" y="252" width="420" height="36" rx="4" fill="#fff" stroke="#bbb"/>'
    + '<rect x="24" y="520" width="190" height="44" rx="4" fill="#2f6f4f"/>'
    + '<text x="52" y="548" fill="#fff" font-family="sans-serif" font-size="17">Submit application</text>'
    + '<rect x="20" y="516" width="198" height="52" rx="6" fill="none" stroke="#0f766e" stroke-width="3"/></svg>';

  const json = (status, body) => new Response(JSON.stringify(body), {
    status, headers: { 'content-type': 'application/json' },
  });
  const err = (status, msg) => json(status, { error: msg });
  const clone = (x) => JSON.parse(JSON.stringify(x));
  const now = () => Math.floor(Date.now() / 1000);

  function summary(run) {
    if (!run) return null;
    const { id, task, status, mode, flow_id, started_at, ended_at, totals } = run;
    return { id, task, status, mode, flow_id, started_at, ended_at, totals };
  }

  function flowSummary(d) {
    const f = d.flow;
    return {
      id: f.id, name: f.name, version: f.version, url_patterns: f.url_patterns, vars: f.vars || [],
      step_count: f.steps.length, runs: d.runs || 0, last_run_at: d.last_run_at || null, updated_at: f.updated_at,
      schedule: d.schedule || null,
    };
  }

  const TIME_KEYS = new Set(['at', 'started_at', 'ended_at', 'created_at', 'updated_at', 'last_run_at', 'last_seen']);

  // Shifts every unix-seconds field so the fixtures' current run started two minutes ago.
  function rebase(x, delta) {
    if (Array.isArray(x)) x.forEach((v) => rebase(v, delta));
    else if (x && typeof x === 'object') {
      for (const [k, v] of Object.entries(x)) {
        if (TIME_KEYS.has(k) && typeof v === 'number') x[k] = v + delta;
        else rebase(v, delta);
      }
    }
    return x;
  }

  const PERIOD_DAYS = { today: 0, '7d': 7, '30d': 30, all: null };
  const DAY = 86400000;
  const localDay = (ms) => {
    const d = new Date(ms);
    return `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, '0')}-${String(d.getDate()).padStart(2, '0')}`;
  };
  const startOfDay = (ms) => { const d = new Date(ms); d.setHours(0, 0, 0, 0); return d.getTime(); };
  const sumBy = (xs, f) => xs.reduce((t, x) => t + f(x), 0);

  // GET /api/overview built from mock/overview.json: tasks carry the extra fields the server
  // derives elsewhere (cache tokens, answer times, replay savings); they are stripped here.
  function overview(fx, period, nowMs) {
    const f = fx || { tasks: [], agents: [], usage_source: 'logs' };
    const shift = f.now_ms ? nowMs - f.now_ms : 0;
    const at = (ms) => (ms == null ? null : ms + shift);
    const all = (f.tasks || []).map((t) => ({ ...t, started_ms: at(t.started_ms), ended_ms: at(t.ended_ms) }));
    const days = PERIOD_DAYS[period];
    const fromMs = days === null
      ? startOfDay(Math.min(nowMs, ...all.map((t) => t.started_ms)))
      : startOfDay(nowMs - days * DAY + (days ? DAY : 0));
    const tasks = all.filter((t) => t.started_ms >= fromMs && t.started_ms <= nowMs);
    const count = (o) => tasks.filter((t) => t.outcome === o).length;
    const [done, failed, stopped] = [count('done'), count('failed'), count('stopped')];
    const agentsIn = Array.from(new Set(tasks.map((t) => t.agent)));
    const tok = (xs) => ({
      input: sumBy(xs, (t) => t.tokens_in), output: sumBy(xs, (t) => t.tokens_out),
      cache_read: sumBy(xs, (t) => t.cache_read || 0), cache_write: sumBy(xs, (t) => t.cache_write || 0),
      cost_usd: sumBy(xs, (t) => t.cost_usd),
    });
    const answers = tasks.flatMap((t) => t.answer_ms || []).sort((a, b) => a - b);
    const byDay = [];
    for (let d = fromMs; d <= nowMs; d = startOfDay(d + DAY + 3600000)) {
      const ts = tasks.filter((t) => localDay(t.started_ms) === localDay(d));
      byDay.push({
        day: localDay(d), tasks: ts.length, cost_usd: sumBy(ts, (t) => t.cost_usd),
        by_agent: Array.from(new Set(ts.map((t) => t.agent))).map((agent) => {
          const a = ts.filter((t) => t.agent === agent);
          return { agent, tasks: a.length, cost_usd: sumBy(a, (t) => t.cost_usd) };
        }),
      });
    }
    const sites = {};
    for (const t of tasks) {
      for (const site of t.sites) {
        const r = sites[site] || (sites[site] = { site, tasks: 0, approvals: 0, denied: 0 });
        r.tasks += 1;
        r.approvals += t.approvals.approved + t.approvals.denied;
        r.denied += t.approvals.denied;
      }
    }
    const replays = tasks.filter((t) => t.replay);
    return {
      period, from_ms: fromMs, to_ms: nowMs, usage_source: f.usage_source,
      tiles: {
        tasks: { total: tasks.length, done, failed, stopped, success_rate: done + failed + stopped ? done / (done + failed + stopped) : 0 },
        tokens: {
          ...tok(tasks), estimated: f.usage_source === 'estimate' || tasks.some((t) => t.estimated),
          by_agent: agentsIn.map((agent) => ({ agent, ...tok(tasks.filter((t) => t.agent === agent)) })).sort((a, b) => b.cost_usd - a.cost_usd),
        },
        approvals: {
          asked: answers.length, approved: sumBy(tasks, (t) => t.approvals.approved), denied: sumBy(tasks, (t) => t.approvals.denied),
          auto_allowed: sumBy(tasks, (t) => t.auto_allowed || 0), median_answer_ms: answers.length ? answers[Math.floor(answers.length / 2)] : null,
        },
        saved: {
          flow_replays: replays.length, model_calls_saved: sumBy(replays, (t) => t.model_calls_saved || 0),
          cost_saved_usd: sumBy(replays, (t) => t.cost_saved_usd || 0), browser_minutes: sumBy(tasks, (t) => t.duration_ms) / 60000,
        },
      },
      by_day: byDay,
      tasks: tasks.slice(0, 50).map(({ cache_read, cache_write, auto_allowed, answer_ms, replay, model_calls_saved, cost_saved_usd, ...t }) => t),
      sites: Object.values(sites).sort((a, b) => b.tasks - a.tasks || a.site.localeCompare(b.site)).slice(0, 10),
      agents: (f.agents || []).map((a) => ({ ...a, last_used_ms: at(a.last_used_ms) })),
    };
  }

  function createMockFetch(fixtures, opts) {
    const o = opts || {};
    const stepMs = o.stepMs == null ? 2600 : o.stepMs;
    const s = clone(fixtures);
    if (s.run && s.run.started_at) rebase(s, now() - 120 - s.run.started_at);
    s.flows = s.flows || [];
    s.confirmations = s.confirmations || [];
    s.learned = s.learned || [];
    // Mock profile values behind settings.profile_keys, shown only on request.
    const profile = Object.fromEntries(((s.settings && s.settings.profile_keys) || []).map((k) => [k, `demo ${k}`]));
    let live = {
      run: s.run || null, confirmations: s.confirmations, connection: s.connection, attention: s.attention || [],
      recaps: (s.recaps || []).slice().sort((a, b) => b.ended_at - a.ended_at),
    };
    // A newer release, so the banner and Settings › Updates have something to show.
    let update = {
      current: '0.1.0', latest: '0.1.2', url: 'https://github.com/turman17/druzhe/releases/tag/v0.1.2',
      checked_at_ms: now() * 1000 - 3600e3, available: true, progress: null, error: null,
      check: true, auto_install: false, extension: { version: '0.1.0', unpacked: true }, extension_outdated: false,
    };
    const subs = new Set();
    let script = (s.events || []).slice();
    let playing = false;

    function emit(type, data) {
      live = view.applyEvent(live, type, data);
      const frame = `event: ${type}\ndata: ${JSON.stringify(data)}\n\n`;
      for (const push of subs) push(frame);
    }

    function play() {
      if (playing || !stepMs) return;
      playing = true;
      const next = () => {
        if (!script.length || !subs.size) { playing = false; return; }
        const e = script.shift();
        const data = clone(e.data);
        if (data.step) data.step.at = now();
        if (e.event === 'confirmation') data.created_at = now();
        emit(e.event, data);
        setTimeout(next, e.delay_ms != null ? e.delay_ms : stepMs);
      };
      setTimeout(next, stepMs);
    }

    function stream(signal) {
      const enc = new TextEncoder();
      let push;
      const body = new ReadableStream({
        start(ctrl) {
          push = (frame) => { try { ctrl.enqueue(enc.encode(frame)); } catch (e) { subs.delete(push); } };
          subs.add(push);
          push(': connected\n\n');
          if (signal) signal.addEventListener('abort', () => { subs.delete(push); try { ctrl.close(); } catch (e) { /* closed */ } });
          play();
        },
        cancel() { subs.delete(push); },
      });
      return new Response(body, { status: 200, headers: { 'content-type': 'text/event-stream' } });
    }

    function replayRun(detail, vars) {
      const f = detail.flow;
      const t = now();
      const sub = (str) => String(str).replace(/%([A-Za-z_]\w*)%/g, (m, k) => (vars[k] != null && vars[k] !== '' ? vars[k] : m));
      const steps = f.steps.map((st, i) => ({
        n: i + 1, at: t, tier: 'replay', model: null, action: JSON.parse(sub(JSON.stringify(st.action))),
        summary: st.note || view.actionLabel(st.action), status: st.irreversible ? 'waiting_confirm' : 'ok',
        input_tokens: 0, output_tokens: 0, cache_read_tokens: 0, cost_usd: 0, duration_ms: 180 + i * 40,
      }));
      const firstGate = steps.findIndex((x) => x.status === 'waiting_confirm');
      const done = firstGate < 0 ? steps : steps.slice(0, firstGate + 1);
      return {
        id: 'r-' + Math.random().toString(36).slice(2, 8), task: `flow: ${f.name}`,
        status: firstGate < 0 ? 'done' : 'waiting_confirm', mode: 'replay', flow_id: f.id,
        started_at: t, ended_at: firstGate < 0 ? t : null, origin: (f.url_patterns[0] || '').split('/').slice(0, 3).join('/'),
        steps: done, snapshot: null, has_screenshot: false,
        totals: { llm_calls: 0, input_tokens: 0, output_tokens: 0, cost_usd: 0 },
      };
    }

    const routes = [
      ['GET', /^\/api\/status$/, () => json(200, {
        version: '0.1.0-mock', connection: live.connection ? live.connection.status : 'disconnected',
        run: summary(live.run), pending_confirmations: live.confirmations.length,
      })],
      ['GET', /^\/api\/runs$/, (m, q) => {
        const list = (s.runs || []).slice();
        if (live.run && !list.some((r) => r.id === live.run.id)) list.unshift(summary(live.run));
        return json(200, list.slice(0, Number(q.get('limit')) || 20));
      }],
      ['GET', /^\/api\/runs\/current$/, () => json(200, { run: live.run })],
      ['GET', /^\/api\/runs\/([^/]+)\/screenshot$/, (m) => (live.run && live.run.id === m[1] && live.run.has_screenshot
        ? new Response(new Blob([SHOT], { type: 'image/svg+xml' }), { status: 200, headers: { 'content-type': 'image/svg+xml' } })
        : err(404, 'no screenshot'))],
      ['POST', /^\/api\/runs\/([^/]+)\/stop$/, (m) => {
        if (!live.run || live.run.id !== m[1]) return err(404, 'run not found');
        script = [];
        emit('run_status', { run_id: m[1], status: 'stopped', totals: live.run.totals, ended_at: now() });
        return json(200, live.run);
      }],
      ['GET', /^\/api\/runs\/([^/]+)$/, (m) => {
        if (live.run && live.run.id === m[1]) return json(200, live.run);
        const r = (s.runs || []).find((x) => x.id === m[1]);
        return r ? json(200, { origin: '', steps: [], snapshot: null, has_screenshot: false, ...r }) : err(404, 'run not found');
      }],
      ['GET', /^\/api\/attention$/, () => json(200, live.attention)],
      ['POST', /^\/api\/attention\/(\d+)\/(fix|decline)$/, (m) => {
        const a = live.attention.find((x) => String(x.id) === m[1] && x.kind !== 'captcha' && x.kind !== 'check');
        if (!a) return err(400, `no open notice ${m[1]}`);
        if (m[2] === 'decline') {
          emit('attention_resolved', a);
          return json(200, { declined: a.id });
        }
        if (a.kind === 'upload_folder' && !a.site) return err(400, 'no folder to allow: the file is in your home folder or the root');
        if (a.kind === 'upload_folder') s.settings.upload_dirs = (s.settings.upload_dirs || []).concat([a.site]);
        else if (a.kind !== 'allowlist' && a.kind !== 'restricted_page') return err(400, `a ${a.kind} notice is fixed in Chrome, not with a button`);
        emit('attention_resolved', a);
        return json(200, { fixed: a.id });
      }],
      ['GET', /^\/api\/confirmations$/, () => json(200, live.confirmations)],
      ['POST', /^\/api\/confirmations\/([^/]+)$/, (m, q, body) => {
        const c = live.confirmations.find((x) => x.id === m[1]);
        if (!c) return err(404, 'confirmation not found or already resolved');
        if (body.decision !== 'approve' && body.decision !== 'deny') return err(400, 'decision must be approve or deny');
        if (body.remember != null && body.remember !== 'allow' && body.remember !== 'ask') return err(400, 'remember must be allow or ask');
        emit('confirmation_resolved', { id: c.id, decision: body.decision });
        if (live.run && live.run.id === c.run_id) {
          emit('run_status', { run_id: c.run_id, status: body.decision === 'approve' ? 'running' : 'stopped', totals: live.run.totals });
        }
        return json(200, { id: c.id, decision: body.decision });
      }],
      ['GET', /^\/api\/flows$/, () => json(200, s.flows.map(flowSummary))],
      ['POST', /^\/api\/flows\/import$/, (m, q, body) => {
        const f = body || {};
        if (typeof f.id !== 'string' || typeof f.name !== 'string' || !Array.isArray(f.steps) || !Number.isInteger(f.version)) {
          return err(400, 'not a flow: needs id, name, version and steps');
        }
        const existing = s.flows.find((d) => d.flow.id === f.id);
        if (existing && existing.flow.version >= f.version) return err(409, `flow ${f.id} v${existing.flow.version} already exists`);
        const d = { flow: { vars: [], url_patterns: [], ...f }, var_defaults: existing ? existing.var_defaults : {}, versions: [{ version: f.version, updated_at: now(), change: 'imported' }].concat(existing ? existing.versions : []) };
        s.flows = s.flows.filter((x) => x.flow.id !== f.id).concat([d]);
        return json(200, flowSummary(d));
      }],
      ['GET', /^\/api\/flows\/([^/]+)\/export$/, (m) => {
        const d = s.flows.find((x) => x.flow.id === m[1]);
        return d ? json(200, d.flow) : err(404, 'flow not found');
      }],
      ['PUT', /^\/api\/flows\/([^/]+)\/vars$/, (m, q, body) => {
        const d = s.flows.find((x) => x.flow.id === m[1]);
        if (!d) return err(404, 'flow not found');
        const unknown = Object.keys(body.defaults || {}).filter((k) => !d.flow.vars.includes(k));
        if (unknown.length) return err(400, 'unknown vars: ' + unknown.join(', '));
        d.var_defaults = { ...body.defaults };
        return json(200, d);
      }],
      ['POST', /^\/api\/flows\/([^/]+)\/run$/, (m, q, body) => {
        const d = s.flows.find((x) => x.flow.id === m[1]);
        if (!d) return err(404, 'flow not found');
        const vars = { ...d.var_defaults, ...(body.vars || {}) };
        const missing = d.flow.vars.filter((k) => vars[k] == null || vars[k] === '');
        if (missing.length) return err(400, 'missing vars: ' + missing.join(', '));
        script = [];
        const run = replayRun(d, vars);
        live = { ...live, run };
        d.runs = (d.runs || 0) + 1;
        d.last_run_at = run.started_at;
        emit('run_status', { run_id: run.id, status: run.status, totals: run.totals });
        if (run.status === 'done') {
          emit('run_recap', {
            task_id: 'flow:' + run.id, title: `Replayed ${d.flow.name}`, steps: run.steps.length,
            wall_ms: run.steps.reduce((t, x) => t + x.duration_ms, 0), tokens: 0, cost_usd: 0, flow: d.flow.name, ended_at: run.ended_at,
          });
        }
        return json(200, { run_id: run.id });
      }],
      ['PUT', /^\/api\/flows\/([^/]+)\/schedule$/, (m, q, body) => {
        const d = s.flows.find((x) => x.flow.id === m[1]);
        if (!d) return err(404, 'flow not found');
        const sched = body.schedule == null ? null : body.schedule;
        if (!view.validSchedule(sched)) return err(400, 'schedule must be "hourly", "daily HH:MM" or null');
        d.schedule = sched;
        return json(200, flowSummary(d));
      }],
      ['GET', /^\/api\/flows\/([^/]+)$/, (m) => {
        const d = s.flows.find((x) => x.flow.id === m[1]);
        return d ? json(200, { ...d, schedule: d.schedule || null }) : err(404, 'flow not found');
      }],
      ['GET', /^\/api\/recaps$/, (m, q) => json(200, { recaps: live.recaps.slice(0, Number(q.get('limit')) || 20) })],
      ['DELETE', /^\/api\/flows\/([^/]+)$/, (m) => {
        if (!s.flows.some((x) => x.flow.id === m[1])) return err(404, 'flow not found');
        s.flows = s.flows.filter((x) => x.flow.id !== m[1]);
        return json(200, { id: m[1] });
      }],
      ['GET', /^\/api\/audit$/, (m, q) => {
        const f = Object.fromEntries(q.entries());
        const all = view.filterAudit(s.audit || [], f);
        return json(200, { entries: all.slice(0, Number(f.limit) || 200), total: all.length });
      }],
      ['GET', /^\/api\/overview$/, (m, q) => {
        const period = q.get('period') || '7d';
        if (!PERIOD_DAYS.hasOwnProperty(period)) return err(400, 'period must be today, 7d, 30d or all');
        return json(200, overview(s.overview, period, Date.now()));
      }],
      ['GET', /^\/api\/settings$/, () => json(200, s.settings)],
      ['GET', /^\/api\/updates$/, () => json(200, { ...update, ...s.settings.updates })],
      ['POST', /^\/api\/updates\/check$/, () => {
        if (!s.settings.updates.check) return json(200, { ...update, ...s.settings.updates });
        update = { ...update, checked_at_ms: now() * 1000 };
        emit('update', { ...update, ...s.settings.updates });
        return json(200, { ...update, ...s.settings.updates });
      }],
      ['POST', /^\/api\/updates\/install$/, () => {
        if (!update.available) return err(400, 'Druzhe is up to date');
        update = { ...update, progress: `Updating to ${update.latest}…`, error: null };
        emit('update', { ...update, ...s.settings.updates });
        return json(200, { ...update, ...s.settings.updates });
      }],
      ['PUT', /^\/api\/settings$/, (m, q, body) => {
        // A section's change: absent fields keep what is saved, agents merge by id.
        const next = { ...s.settings, ...body };
        if (body.agents) next.agents = s.settings.agents.map((a) => ({ ...a, ...(body.agents.find((x) => x.id === a.id) || {}) }));
        const errs = view.settingsErrors(next);
        const first = Object.entries(errs)[0];
        if (first) return err(400, `${first[0]}: ${first[1]}`);
        s.settings = next;
        return json(200, s.settings);
      }],
      ['GET', /^\/api\/profile\/(.+)$/, (m) => {
        const k = decodeURIComponent(m[1]);
        return k in profile ? json(200, { key: k, value: profile[k] }) : err(400, `no profile value "${k}"`);
      }],
      ['PUT', /^\/api\/profile\/(.+)$/, (m, q, body) => {
        const k = decodeURIComponent(m[1]);
        if (!/^[A-Za-z0-9_-]+(\.[A-Za-z0-9_-]+)*$/.test(k)) return err(400, `"${k}" is not a profile key`);
        profile[k] = String(body.value);
        s.settings.profile_keys = Object.keys(profile);
        return json(200, { keys: s.settings.profile_keys });
      }],
      ['DELETE', /^\/api\/profile\/(.+)$/, (m) => {
        const k = decodeURIComponent(m[1]);
        if (!(k in profile)) return err(400, `no profile value "${k}"`);
        delete profile[k];
        s.settings.profile_keys = Object.keys(profile);
        return json(200, { keys: s.settings.profile_keys });
      }],
      ['GET', /^\/api\/learned$/, () => json(200, s.learned)],
      ['DELETE', /^\/api\/learned\/(.+)$/, (m) => {
        if (!s.learned.some((x) => x.key === m[1])) return err(404, 'not remembered');
        s.learned = s.learned.filter((x) => x.key !== m[1]);
        return json(200, { key: m[1] });
      }],
      ['GET', /^\/api\/connection$/, () => json(200, live.connection)],
      ['PUT', /^\/api\/connection$/, (m, q, body) => {
        if (body.mode !== 'auto_connect' && body.mode !== 'extension') return err(400, 'mode must be auto_connect or extension');
        const c = { ...live.connection, mode: body.mode };
        const ext = c.extension || {};
        c.status = body.mode === 'auto_connect' ? 'connected' : ext.connected ? 'connected' : ext.host_installed ? 'waiting' : 'not_set_up';
        emit('connection', c);
        return json(200, c);
      }],
      ['POST', /^\/api\/connection\/tabs\/([^/]+)\/attach$/, (m) => {
        const c = live.connection;
        if (!c.tabs.some((t) => String(t.id) === m[1])) return err(404, 'tab not found');
        const next = { ...c, tabs: c.tabs.map((t) => (String(t.id) === m[1] && !t.owner ? { ...t, owner: 'user' } : t)) };
        emit('connection', next);
        return json(200, next);
      }],
      // Settings › Tabs: a user tab is detached and its grant dropped; an agent tab is closed.
      ['POST', /^\/api\/connection\/tabs\/([^/]+)\/release$/, (m) => {
        const c = live.connection;
        const t = c.tabs.find((x) => String(x.id) === m[1]);
        if (!t) return err(404, 'tab not found');
        const tabs = t.owner === 'agent' ? c.tabs.filter((x) => x !== t) : c.tabs.map((x) => (x === t ? { ...x, owner: null } : x));
        const next = { ...c, tabs };
        emit('connection', next);
        return json(200, next);
      }],
      ['GET', /^\/api\/agents$/, () => json(200, s.agents)],
      // Connects what it's asked (default: every agent found), like the server with stub hosts.
      ['POST', /^\/api\/agents\/(connect|disconnect)$/, (m, q, body) => {
        const on = m[1] === 'connect';
        const ids = (body && body.hosts) || (on ? s.agents.agents.filter((a) => a.present).map((a) => a.id) : null);
        if (!ids || !ids.length) return err(400, 'name the agents to disconnect in `hosts`');
        const bad = ids.find((id) => !s.agents.agents.some((a) => a.id === id));
        if (bad) return err(400, `unknown agent "${bad}"`);
        const results = [];
        s.agents.agents = s.agents.agents.map((a) => {
          if (!ids.includes(a.id)) return a;
          results.push({ id: a.id, label: a.label, not_found: !a.present, steps: [] });
          if (!a.present) return a;
          return { ...a, mcp: a.mcp === null ? null : on, old_mcp: false, skill: a.skill && { ...a.skill, installed: on } };
        });
        if (on) s.agents.first_run = false;
        return json(200, { ...s.agents, results });
      }],
    ];

    return async function mockFetch(url, init) {
      const i = init || {};
      const u = new URL(url, 'http://mock.local');
      const method = (i.method || 'GET').toUpperCase();
      if (u.pathname === '/api/events') return stream(i.signal);
      let body = {};
      if (i.body) {
        try { body = JSON.parse(i.body); } catch (e) { return err(400, 'invalid JSON'); }
      }
      for (const [m, re, handler] of routes) {
        if (m !== method) continue;
        const match = u.pathname.match(re);
        if (match) return handler(match.map((x, k) => (k ? decodeURIComponent(x) : x)), u.searchParams, body);
      }
      return err(404, `no route ${method} ${u.pathname}`);
    };
  }

  return { createMockFetch, overview };
});
