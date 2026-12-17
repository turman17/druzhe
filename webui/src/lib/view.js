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

  // A folder for guard.upload_dirs as typed: absolute or ~/, never the root or the home folder.
  // The daemon also checks it exists and is not a folder holding the home folder.
  function uploadDirError(dir) {
    const d = String(dir || '').trim();
    if (!d) return 'enter a folder';
    if (!d.startsWith('/') && !d.startsWith('~/') && d !== '~') return 'use an absolute path or one starting with ~/';
    const bare = d.replace(/\/+$/, '');
    if (bare === '' || bare === '~') return 'too broad: pick a folder inside your home folder';
    return null;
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
    for (const d of (s && s.upload_dirs) || []) {
      const e = uploadDirError(d);
      if (e) errs['upload:' + d] = e;
    }
    return errs;
  }

  // The Settings page's sections and the fields each one saves.
  const SECTIONS = {
    approvals: ['approvals_mode', 'trusted_sites', 'native_dialog'],
    agents: ['agents'],
    sites: ['allowlist'],
    folders: ['upload_dirs'],
    tabs: ['any_tab', 'background', 'close_tabs_when_done'],
    usage: ['read_agent_logs'],
    updates: ['updates'],
    models: ['providers', 'tiers'],
  };
  // What a save sends: only the fields (of `keys`, default all) that differ from what was loaded,
  // and only the agents whose access changed, so a page loaded before a change made elsewhere (the
  // extension, another tab) never writes back its stale copy. Providers and tiers go together.
  function settingsPatch(draft, loaded, keys) {
    const same = (a, b) => JSON.stringify(a) === JSON.stringify(b);
    const out = {};
    for (const k of keys || Object.keys(draft || {})) {
      if (k === 'profile_keys' || k === 'agents' || same(draft[k], loaded && loaded[k])) continue;
      out[k] = draft[k];
    }
    if ('providers' in out || 'tiers' in out) { out.providers = draft.providers; out.tiers = draft.tiers; }
    if (!keys || keys.includes('agents')) {
      const before = new Map(((loaded && loaded.agents) || []).map((a) => [a.id, a.access]));
      const agents = (draft.agents || []).filter((a) => before.get(a.id) !== a.access);
      if (agents.length > 0) out.agents = agents;
    }
    return out;
  }

  const TONE = {
    running: 'accent', waiting_confirm: 'warn', done: 'ok', ok: 'ok', healed: 'warn', failed: 'danger',
    stopped: 'off', denied: 'danger', unanswered: 'warn', blocked: 'danger', approved: 'ok', error: 'danger',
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
      case 'update':
        return { ...state, update: data };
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
      // Open human checks and notices, oldest first.
      case 'attention': {
        const list = state.attention || [];
        if (list.some((a) => a.id === data.id)) return state;
        return { ...state, attention: list.concat([data]) };
      }
      case 'attention_resolved': {
        const list = state.attention || [];
        return list.some((a) => a.id === data.id) ? { ...state, attention: list.filter((a) => a.id !== data.id) } : state;
      }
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

  // --- Overview (GET /api/overview) ---

  const PERIODS = [
    { value: 'today', label: 'Today' }, { value: '7d', label: '7 days' },
    { value: '30d', label: '30 days' }, { value: 'all', label: 'All' },
  ];

  // Fixed color slot per agent (validated as a set; see tokens/colors.css --agent-*). Never by rank.
  const AGENT_SLOT = { 'Claude Code': 1, Codex: 2, 'Gemini CLI': 3, Antigravity: 4, Cursor: 5, Standalone: 6 };
  function agentColor(agent) {
    return `var(--agent-${AGENT_SLOT[agent] || 'other'})`;
  }

  // "≈" marks a figure estimated from Druzhe's own output (chars ÷ 4) instead of the agent's logs.
  function approx(estimated, s) {
    return estimated ? '≈' + s : s;
  }

  function fmtPct(x) {
    return x == null || !isFinite(x) ? '–' : Math.round(x * 100) + '%';
  }

  // Minutes -> "42 min" / "3.5 h".
  function fmtMinutes(m) {
    m = m || 0;
    if (m < 60) return Math.round(m) + ' min';
    return (m / 60).toFixed(1).replace(/\.0$/, '') + ' h';
  }

  // Unix ms -> "14:05" today, "Tue 14:05" this week, else "Nov 12".
  function fmtWhen(ms, nowMs) {
    if (!ms) return '–';
    const d = new Date(ms);
    const now = new Date(nowMs == null ? Date.now() : nowMs);
    const p = (x) => String(x).padStart(2, '0');
    const hm = `${p(d.getHours())}:${p(d.getMinutes())}`;
    if (d.toDateString() === now.toDateString()) return hm;
    if (now - d < 6 * 86400000) return d.toLocaleDateString('en-US', { weekday: 'short' }) + ' ' + hm;
    return d.toLocaleDateString('en-US', { month: 'short', day: 'numeric' });
  }

  // The agents that appear in a by_day series, in their fixed slot order.
  function chartAgents(byDay) {
    const seen = new Set();
    for (const d of byDay || []) for (const a of d.by_agent || []) if (a.tasks || a.cost_usd) seen.add(a.agent);
    return Array.from(seen).sort((a, b) => (AGENT_SLOT[a] || 99) - (AGENT_SLOT[b] || 99) || a.localeCompare(b));
  }

  // Stacked columns for one measure ('tasks' | 'cost_usd'): segments bottom-up in agent order, plus
  // a "nice" axis max and three gridline values.
  function stackDays(byDay, measure) {
    const agents = chartAgents(byDay);
    const cols = (byDay || []).map((d) => {
      const by = Object.fromEntries((d.by_agent || []).map((a) => [a.agent, a[measure] || 0]));
      const segs = agents.filter((a) => by[a]).map((a) => ({ agent: a, value: by[a] }));
      return { day: d.day, total: d[measure] || 0, segs };
    });
    const top = Math.max(0, ...cols.map((c) => c.total));
    const max = niceMax(top);
    return { agents, cols, max, ticks: [max / 3, (2 * max) / 3, max] };
  }

  function niceMax(v) {
    if (!(v > 0)) return 1;
    const pow = Math.pow(10, Math.floor(Math.log10(v)));
    for (const m of [1, 1.5, 2, 3, 4, 5, 6, 8, 10]) if (m * pow >= v) return m * pow;
    return 10 * pow;
  }

  // An overview with nothing in it: the page shows the first-task hint instead of zeros.
  function overviewEmpty(o) {
    return !o || (!o.tiles.tasks.total && !(o.tasks || []).length);
  }

  // Share of each outcome, for the Tasks tile bar.
  function outcomeShares(t) {
    const n = t.done + t.failed + t.stopped;
    if (!n) return [];
    return [['done', t.done], ['failed', t.failed], ['stopped', t.stopped]].filter(([, v]) => v).map(([k, v]) => ({ outcome: k, share: v / n, n: v }));
  }

  return {
    fmtUsd, fmtTokens, fmtMs, fmtAgo, fmtClock,
    locatorLabel, targetLabel, postconditionLabel, actionLabel, placeholders,
    sumTotals, filterAudit, validKeyRef, uploadDirError, settingsErrors, settingsPatch, SECTIONS, tone, applyEvent,
    rememberFor, siteOf, learnedRow, validSchedule, scheduleLabel, sendingTarget,
    agentState, agentParts, welcomeState, agentErrors,
    PERIODS, agentColor, approx, fmtPct, fmtMinutes, fmtWhen, chartAgents, stackDays, niceMax, overviewEmpty, outcomeShares,
  };
});
