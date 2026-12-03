/* Pure view logic: formatting, summaries of core types, filters and the live-event reducer.
   No DOM, no React; loaded as a browser global (window.BA.view) and by node:test. */
(function (root, factory) {
  if (typeof module === 'object' && module.exports) module.exports = factory();
  else (root.BA = root.BA || {}).view = factory();
})(typeof globalThis !== 'undefined' ? globalThis : this, function () {
  'use strict';

  function fmtUsd(n) {
    if (!n) return '$0';
    if (n < 0.01) return '$' + n.toFixed(4);
    if (n < 100) return '$' + n.toFixed(2);
    return '$' + Math.round(n).toLocaleString('en-US');
  }

  function fmtTokens(n) {
    n = n || 0;
    if (n >= 1e6) return (n / 1e6).toFixed(2).replace(/\.?0+$/, '') + 'M';
    if (n >= 1e3) return (n / 1e3).toFixed(1).replace(/\.0$/, '') + 'k';
    return String(n);
  }

  function fmtMs(ms) {
    if (ms == null) return '–';
    if (ms < 1000) return ms + 'ms';
    if (ms < 60000) return (ms / 1000).toFixed(1).replace(/\.0$/, '') + 's';
    return Math.floor(ms / 60000) + 'm ' + Math.round((ms % 60000) / 1000) + 's';
  }

  // Unix seconds -> "12s ago" / "4m ago" / "3h ago" / "2d ago".
  function fmtAgo(at, now) {
    if (!at) return '–';
    const s = Math.max(0, Math.round((now == null ? Date.now() / 1000 : now) - at));
    if (s < 60) return s + 's ago';
    if (s < 3600) return Math.floor(s / 60) + 'm ago';
    if (s < 86400) return Math.floor(s / 3600) + 'h ago';
    return Math.floor(s / 86400) + 'd ago';
  }

  function fmtClock(at) {
    if (!at) return '–';
    const d = new Date(at * 1000);
    const p = (x) => String(x).padStart(2, '0');
    return `${d.getFullYear()}-${p(d.getMonth() + 1)}-${p(d.getDate())} ${p(d.getHours())}:${p(d.getMinutes())}:${p(d.getSeconds())}`;
  }

  function locatorLabel(l) {
    if (!l) return '?';
    if (l.role) return l.name ? `${l.role} "${l.name}"` : l.role;
    if (l.label) return `label "${l.label}"`;
    if (l.name) return `"${l.name}"`;
    if (l.text_near) return `near "${l.text_near}"`;
    if (l.css) return `css ${l.css}`;
    if (l.xpath) return `xpath ${l.xpath}`;
    return '?';
  }

  // core::Target serializes as {"ref": "e4"} or {"locator": {...}}.
  function targetLabel(t) {
    if (!t) return '';
    if (t.ref) return '@' + t.ref;
    return locatorLabel(t.locator);
  }

  function postconditionLabel(pc) {
    if (!pc) return '';
    if (typeof pc !== 'object') return String(pc);
    const [k, v] = Object.entries(pc)[0] || [];
    switch (k) {
      case 'url_matches': return `url ~ ${v}`;
      case 'element_present': return `present ${locatorLabel(v)}`;
      case 'element_absent': return `absent ${locatorLabel(v)}`;
      case 'text_contains': return `text "${v.text}"` + (v.target ? ` in ${locatorLabel(v.target)}` : '');
      case 'value_equals': return `${locatorLabel(v.target)} = "${v.value}"`;
      case 'any': return 'any(' + v.map(postconditionLabel).join(' | ') + ')';
      case 'all': return 'all(' + v.map(postconditionLabel).join(' & ') + ')';
      default: return k || '';
    }
  }

  function waitLabel(c) {
    if (typeof c === 'string') return c;
    if (c && c.ms != null) return c.ms + 'ms';
    if (c && c.until) return 'until ' + postconditionLabel(c.until);
    return '';
  }

  // core::Action (internally tagged by "action") -> one terse line.
  function actionLabel(a) {
    if (!a) return '';
    const t = targetLabel(a.target);
    switch (a.action) {
      case 'navigate': return `navigate ${a.url}`;
      case 'click': return `click ${t}`;
      case 'fill': return `fill ${t} ← ${a.value}`;
      case 'type': return `type ${t} ← ${a.text}`;
      case 'select': return `select ${t} ← ${(a.values || []).join(', ')}`;
      case 'check': return `${a.checked ? 'check' : 'uncheck'} ${t}`;
      case 'upload': return `upload ${t} ← ${(a.paths || []).join(', ')}`;
      case 'press': return `press ${a.key}`;
      case 'scroll': return `scroll ${t ? t + ' ' : ''}${a.dx || 0},${a.dy || 0}`;
      case 'wait': return `wait ${waitLabel(a.cond)}`;
      default: return a.action || '';
    }
  }

  const PLACEHOLDER = /%[A-Za-z_][\w]*%|\{\{\s*profile\.[\w.]+\s*\}\}/g;

  // Every `%var%` / `{{profile.x}}` found in a string or nested object, deduped, in order.
  function placeholders(v) {
    const out = [];
    const walk = (x) => {
      if (typeof x === 'string') {
        for (const m of x.match(PLACEHOLDER) || []) if (!out.includes(m)) out.push(m);
      } else if (Array.isArray(x)) x.forEach(walk);
      else if (x && typeof x === 'object') Object.values(x).forEach(walk);
    };
    walk(v);
    return out;
  }

  function sumTotals(steps) {
    const t = { llm_calls: 0, input_tokens: 0, output_tokens: 0, cost_usd: 0 };
    for (const s of steps || []) {
      if (s.tier !== 'replay') t.llm_calls += 1;
      t.input_tokens += s.input_tokens || 0;
      t.output_tokens += s.output_tokens || 0;
      t.cost_usd += s.cost_usd || 0;
    }
    return t;
  }

  // Share of steps that replayed with no LLM call, 0..1 (null when there were no steps).
  function replayShare(row) {
    const total = (row.replay_steps || 0) + (row.llm_steps || 0);
    return total ? row.replay_steps / total : null;
  }

  function usageTotals(rows) {
    const t = { runs: 0, llm_calls: 0, input_tokens: 0, output_tokens: 0, cost_usd: 0, replay_steps: 0, llm_steps: 0 };
    for (const r of rows || []) for (const k of Object.keys(t)) t[k] += r[k] || 0;
    return t;
  }

  function matchAudit(e, f) {
    if (!f) return true;
    if (f.kind && e.kind !== f.kind) return false;
    if (f.outcome && e.outcome !== f.outcome) return false;
    if (f.run_id && e.run_id !== f.run_id) return false;
    if (f.since && e.at < Number(f.since)) return false;
    if (f.q) {
      const q = String(f.q).toLowerCase();
      if (![e.summary, e.origin, e.run_id, e.kind].some((s) => s && String(s).toLowerCase().includes(q))) return false;
    }
    return true;
  }

  function filterAudit(entries, f) {
    return (entries || []).filter((e) => matchAudit(e, f));
  }

  const ENV_REF = /^env:[A-Za-z_][A-Za-z0-9_]*$/;

  // Keys are stored only as env: references; an empty value means "no key" (e.g. ollama).
  function validKeyRef(s) {
    return s == null || s === '' || ENV_REF.test(s);
  }

  function settingsErrors(s) {
    const errs = {};
    const ids = new Set();
    for (const p of (s && s.providers) || []) {
      if (!p.id) errs['provider:' + p.id] = 'id is required';
      else if (ids.has(p.id)) errs['provider:' + p.id] = 'duplicate id';
      ids.add(p.id);
      if (!validKeyRef(p.api_key)) errs['key:' + p.id] = 'use env:NAME, never a raw key';
    }
    for (const [tier, v] of Object.entries((s && s.tiers) || {})) {
      if (v === 'auto') continue;
      const id = String(v || '').split('/')[0];
      if (!v || !String(v).includes('/') || !ids.has(id)) errs['tier:' + tier] = 'pick auto or <provider>/<model>';
    }
    return errs;
  }

  const TONE = {
    running: 'accent', waiting_confirm: 'warn', done: 'ok', ok: 'ok', healed: 'warn', failed: 'danger',
    stopped: 'off', denied: 'danger', blocked: 'danger', approved: 'ok', error: 'danger',
    connected: 'ok', connecting: 'warn', waiting: 'warn', not_set_up: 'warn', disconnected: 'danger',
  };
  function tone(status) {
    return TONE[status] || 'off';
  }

  // What an approval remembers for the element on its site. "Always allow" only counts with
  // approve, so a deny never stops the asking; "always ask" counts with either decision.
  function rememberFor(choice, decision) {
    if (choice === 'allow') return decision === 'approve' ? 'allow' : undefined;
    return choice === 'ask' ? 'ask' : undefined;
  }

  // "https://substack.com:8080" -> "substack.com:8080"; anything unparsable as is.
  function siteOf(origin) {
    try { return new URL(origin).host || origin; } catch (e) { return origin; }
  }

  // One remembered button as Settings shows it: what it did and the user's choice.
  function learnedRow(l) {
    return {
      site: siteOf(l.origin),
      button: `${l.role} "${l.name}"`,
      did: l.kind === 'commits' ? (l.last ? `sent ${l.last}` : 'sends data') : 'only changes the page',
      choice: l.user === 'allow' ? 'always allow' : l.user === 'ask' ? 'always ask' : l.kind === 'commits' ? 'asks (learned)' : 'allowed (learned)',
    };
  }

  const SCHEDULE = /^(?:hourly|daily (?:[01]\d|2[0-3]):[0-5]\d)$/;

  // A flow schedule as flows.toml stores it: "hourly" or "daily HH:MM" (24h, local); null is off.
  function validSchedule(s) {
    return s == null || SCHEDULE.test(s);
  }

  function scheduleLabel(s) {
    if (!s) return 'off';
    return s === 'hourly' ? 'every hour' : 'daily at ' + s.slice(6);
  }

  // core::Sending -> "POST substack.com/api/v1/drafts" (the url already has no query string).
  function sendingTarget(s) {
    if (!s) return '';
    try {
      const u = new URL(s.url);
      return `${s.method} ${u.host}${u.pathname}`;
    } catch (e) {
      return `${s.method} ${s.url}`;
    }
  }

  // Applies one SSE event to the live state {run, confirmations, connection, recaps}; returns a new state.
  function applyEvent(state, type, data) {
    switch (type) {
      case 'run_step': {
        const run = state.run;
        if (!run || run.id !== data.run_id) return state;
        const steps = run.steps.slice();
        const i = steps.findIndex((s) => s.n === data.step.n);
        if (i >= 0) steps[i] = data.step;
        else steps.push(data.step);
        steps.sort((a, b) => a.n - b.n);
        return { ...state, run: { ...run, steps } };
      }
      case 'run_status': {
        const run = state.run;
        if (!run || run.id !== data.run_id) return { ...state, stale: true };
        const next = { ...run, status: data.status, totals: data.totals || run.totals };
        if (data.snapshot !== undefined) next.snapshot = data.snapshot;
        if (data.has_screenshot !== undefined) next.has_screenshot = data.has_screenshot;
        if (data.ended_at !== undefined) next.ended_at = data.ended_at;
        return { ...state, run: next };
      }
      case 'confirmation': {
        const list = state.confirmations || [];
        if (list.some((c) => c.id === data.id)) return state;
        return { ...state, confirmations: list.concat([data]) };
      }
      case 'confirmation_resolved':
        return { ...state, confirmations: (state.confirmations || []).filter((c) => c.id !== data.id) };
      case 'attention':
        return { ...state, attention: data };
      case 'attention_resolved':
        return state.attention && state.attention.id === data.id ? { ...state, attention: null } : state;
      case 'connection':
        return { ...state, connection: data };
      case 'run_recap':
        return { ...state, recaps: [data].concat((state.recaps || []).filter((r) => r.task_id !== data.task_id)) };
      default:
        return state;
    }
  }

  // An agent row on the Welcome and Connection pages (GET /api/agents): 'not_found' (not on
  // this machine), 'connected' (MCP server and skill in place), else 'not_connected'.
  function agentState(a) {
    if (!a.present) return 'not_found';
    if (a.mcp !== false && (!a.skill || a.skill.installed)) return 'connected';
    return 'not_connected';
  }

  // What Druzhe gives the agent: "MCP · skill", "MCP" (Antigravity) or "skill" (Cursor).
  function agentParts(a) {
    return [a.mcp !== null && 'MCP', a.skill && 'skill'].filter(Boolean).join(' · ');
  }

  // The Welcome page headline state from the agents list: 'connecting' while a connect runs,
  // 'none_found', 'connected' (every agent found is connected), 'partial' or 'not_connected'.
  function welcomeState(agents, busy) {
    if (busy) return 'connecting';
    const found = (agents || []).filter((a) => a.present);
    if (!found.length) return 'none_found';
    const n = found.filter((a) => agentState(a) === 'connected').length;
    if (n === found.length) return 'connected';
    return n ? 'partial' : 'not_connected';
  }

  // The first error per agent id in a connect/disconnect response's `results`.
  function agentErrors(results) {
    const out = {};
    for (const r of results || []) {
      const s = (r.steps || []).find((x) => x.error);
      if (s) out[r.id] = s.error;
    }
    return out;
  }

  return {
    fmtUsd, fmtTokens, fmtMs, fmtAgo, fmtClock,
    locatorLabel, targetLabel, postconditionLabel, actionLabel, placeholders,
    sumTotals, replayShare, usageTotals, filterAudit, validKeyRef, settingsErrors, tone, applyEvent,
    rememberFor, siteOf, learnedRow, validSchedule, scheduleLabel, sendingTarget,
    agentState, agentParts, welcomeState, agentErrors,
  };
});
