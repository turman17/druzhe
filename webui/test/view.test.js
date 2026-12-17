const test = require('node:test');
const assert = require('node:assert/strict');
const v = require('../src/lib/view.js');

test('money and token formatting', () => {
  assert.equal(v.fmtUsd(0), '$0');
  assert.equal(v.fmtUsd(0.0042), '$0.0042');
  assert.equal(v.fmtUsd(0.191), '$0.19');
  assert.equal(v.fmtUsd(1234.5), '$1,235');
  assert.equal(v.fmtTokens(950), '950');
  assert.equal(v.fmtTokens(15826), '15.8k');
  assert.equal(v.fmtTokens(2000), '2k');
  assert.equal(v.fmtTokens(1500000), '1.5M');
  assert.equal(v.fmtMs(640), '640ms');
  assert.equal(v.fmtMs(2140), '2.1s');
  assert.equal(v.fmtAgo(100, 145), '45s ago');
  assert.equal(v.fmtAgo(0, 145), '–');
  assert.equal(v.fmtAgo(100, 100 + 3 * 86400), '3d ago');
});

test('action labels follow core::Action serde', () => {
  assert.equal(v.actionLabel({ action: 'click', target: { ref: 'e4' } }), 'click @e4');
  assert.equal(v.actionLabel({ action: 'fill', target: { locator: { role: 'textbox', name: 'Email' } }, value: '{{profile.email}}' }),
    'fill textbox "Email" ← {{profile.email}}');
  assert.equal(v.actionLabel({ action: 'scroll', dy: 400 }), 'scroll 0,400');
  assert.equal(v.actionLabel({ action: 'wait', cond: 'load' }), 'wait load');
  assert.equal(v.actionLabel({ action: 'wait', cond: { until: { url_matches: '*/done' } } }), 'wait until url ~ */done');
  assert.equal(v.actionLabel({ action: 'check', target: { locator: { label: 'Agree' } }, checked: false }), 'uncheck label "Agree"');
});

test('postcondition labels nest', () => {
  const pc = { all: [{ element_absent: { css: '.spinner' } }, { any: [{ text_contains: { text: 'Thanks' } }, { value_equals: { target: { css: '#q' }, value: 'x' } }] }] };
  assert.equal(v.postconditionLabel(pc), 'all(absent css .spinner & any(text "Thanks" | css #q = "x"))');
});

test('placeholders finds vars and profile refs once, in order', () => {
  const a = { action: 'fill', target: { locator: { label: '%field%' } }, value: '{{profile.email}} %cv% {{ profile.email }} %cv%' };
  assert.deepEqual(v.placeholders(a), ['%field%', '{{profile.email}}', '%cv%', '{{ profile.email }}']);
  assert.deepEqual(v.placeholders({ url: 'https://x.test/50%off' }), []);
});

test('step totals', () => {
  const steps = [{ tier: 'replay' }, { tier: 'cheap', input_tokens: 10, output_tokens: 2, cost_usd: 0.001 }, { tier: 'top', input_tokens: 5, output_tokens: 1, cost_usd: 0.01 }];
  assert.deepEqual(v.sumTotals(steps), { llm_calls: 2, input_tokens: 15, output_tokens: 3, cost_usd: 0.011 });
});

test('audit filter', () => {
  const e = [
    { id: 1, at: 10, run_id: 'r1', kind: 'action', origin: 'https://a.test', summary: 'click Submit', outcome: 'ok' },
    { id: 2, at: 20, run_id: 'r2', kind: 'confirm', origin: 'https://b.test', summary: 'publish', outcome: 'denied' },
  ];
  assert.deepEqual(v.filterAudit(e, { q: 'B.TEST' }).map((x) => x.id), [2]);
  assert.deepEqual(v.filterAudit(e, { kind: 'action' }).map((x) => x.id), [1]);
  assert.deepEqual(v.filterAudit(e, { outcome: 'denied', run_id: 'r2' }).map((x) => x.id), [2]);
  assert.deepEqual(v.filterAudit(e, { since: '15' }).map((x) => x.id), [2]);
  assert.equal(v.filterAudit(e, {}).length, 2);
});

test('settings validation: env refs only, tiers point at known providers', () => {
  assert.ok(v.validKeyRef('env:ANTHROPIC_API_KEY'));
  assert.ok(v.validKeyRef(null));
  assert.ok(v.validKeyRef(''));
  assert.ok(!v.validKeyRef('sk-ant-123'));
  assert.ok(!v.validKeyRef('env:'));
  const ok = { providers: [{ id: 'a', api_key: 'env:A' }], tiers: { cheap: 'a/haiku', top: 'auto', vision: 'auto' } };
  assert.deepEqual(v.settingsErrors(ok), {});
  const bad = { providers: [{ id: 'a', api_key: 'sk-raw' }, { id: 'a', api_key: null }], tiers: { cheap: 'b/x', top: 'a', vision: 'auto' } };
  assert.deepEqual(Object.keys(v.settingsErrors(bad)).sort(), ['key:a', 'provider:a', 'tier:cheap', 'tier:top']);
});

test('applyEvent updates live state immutably', () => {
  const s0 = { run: { id: 'r1', status: 'running', steps: [{ n: 1, status: 'ok' }], totals: {} }, confirmations: [], connection: null };
  const s1 = v.applyEvent(s0, 'run_step', { run_id: 'r1', step: { n: 2, status: 'running' } });
  const s2 = v.applyEvent(s1, 'run_step', { run_id: 'r1', step: { n: 2, status: 'ok' } });
  assert.deepEqual(s2.run.steps.map((s) => [s.n, s.status]), [[1, 'ok'], [2, 'ok']]);
  assert.equal(s0.run.steps.length, 1);
  assert.equal(v.applyEvent(s2, 'run_step', { run_id: 'other', step: { n: 9 } }), s2);
  const s3 = v.applyEvent(s2, 'run_status', { run_id: 'r1', status: 'waiting_confirm', totals: { llm_calls: 3 }, has_screenshot: true });
  assert.equal(s3.run.status, 'waiting_confirm');
  assert.equal(s3.run.has_screenshot, true);
  assert.equal(v.applyEvent(s3, 'run_status', { run_id: 'r9', status: 'running' }).stale, true);
  const s4 = v.applyEvent(s3, 'confirmation', { id: 'c1' });
  assert.equal(v.applyEvent(s4, 'confirmation', { id: 'c1' }).confirmations.length, 1);
  assert.equal(v.applyEvent(s4, 'confirmation_resolved', { id: 'c1', decision: 'deny' }).confirmations.length, 0);
  const a1 = v.applyEvent(s4, 'attention', { id: 7, kind: 'captcha', site: 'shop.test', message: 'm', tab_id: 3 });
  assert.equal(a1.attention[0].site, 'shop.test');
  assert.equal(v.applyEvent(a1, 'attention', { id: 7 }), a1);
  const a2 = v.applyEvent(a1, 'attention', { id: 8, kind: 'allowlist', site: 'docs.test', message: 'm', tab_id: 3 });
  assert.deepEqual(a2.attention.map((a) => a.id), [7, 8]);
  assert.equal(v.applyEvent(a2, 'attention_resolved', { id: 9 }), a2);
  assert.deepEqual(v.applyEvent(a2, 'attention_resolved', { id: 7 }).attention.map((a) => a.id), [8]);
  assert.deepEqual(v.applyEvent(s4, 'connection', { status: 'connected' }).connection, { status: 'connected' });
  assert.equal(v.applyEvent(s4, 'unknown', {}), s4);
});

test('tone covers every status the API sends', () => {
  for (const s of ['running', 'waiting_confirm', 'done', 'failed', 'stopped', 'ok', 'healed', 'denied', 'unanswered', 'approved', 'blocked', 'connected', 'disconnected']) {
    assert.notEqual(v.tone(s), undefined);
  }
  assert.equal(v.tone('nope'), 'off');
  assert.equal(v.tone('unanswered'), 'warn', 'nobody answered is not a deny');
});

test('rememberFor: always allow only with approve, always ask with either', () => {
  assert.equal(v.rememberFor('allow', 'approve'), 'allow');
  assert.equal(v.rememberFor('allow', 'deny'), undefined);
  assert.equal(v.rememberFor('ask', 'approve'), 'ask');
  assert.equal(v.rememberFor('ask', 'deny'), 'ask');
  assert.equal(v.rememberFor(null, 'approve'), undefined);
});

test('learnedRow says what the button did and the choice', () => {
  const base = { key: 'k', origin: 'https://substack.com', role: 'button', name: 'Publish now', seen: 1 };
  assert.deepEqual(v.learnedRow({ ...base, kind: 'commits', last: 'POST /publish' }),
    { site: 'substack.com', button: 'button "Publish now"', did: 'sent POST /publish', choice: 'asks (learned)' });
  assert.equal(v.learnedRow({ ...base, kind: 'ui_only' }).did, 'only changes the page');
  assert.equal(v.learnedRow({ ...base, kind: 'ui_only' }).choice, 'allowed (learned)');
  assert.equal(v.learnedRow({ ...base, kind: 'commits', user: 'allow' }).choice, 'always allow');
  assert.equal(v.learnedRow({ ...base, kind: 'ui_only', user: 'ask' }).choice, 'always ask');
  assert.equal(v.siteOf('not a url'), 'not a url');
});

test('flow schedules: hourly or daily HH:MM, null is off', () => {
  for (const s of [null, undefined, 'hourly', 'daily 09:00', 'daily 23:59']) assert.ok(v.validSchedule(s), String(s));
  for (const s of ['', 'daily', 'daily 9:00', 'daily 24:00', 'weekly', 'hourly ']) assert.ok(!v.validSchedule(s), s);
  assert.equal(v.scheduleLabel(null), 'off');
  assert.equal(v.scheduleLabel('hourly'), 'every hour');
  assert.equal(v.scheduleLabel('daily 09:00'), 'daily at 09:00');
});

test('sendingTarget: method, host and path of a held request', () => {
  assert.equal(v.sendingTarget({ method: 'POST', url: 'https://substack.com/api/v1/drafts' }), 'POST substack.com/api/v1/drafts');
  assert.equal(v.sendingTarget({ method: 'PUT', url: 'not a url' }), 'PUT not a url');
  assert.equal(v.sendingTarget(null), '');
});

test('applyEvent: run_recap prepends once per task', () => {
  const r = { task_id: 'act:mcp-3', title: 'Published a draft', steps: 4, wall_ms: 9000 };
  const s1 = v.applyEvent({ recaps: [] }, 'run_recap', r);
  assert.deepEqual(s1.recaps, [r]);
  const s2 = v.applyEvent(s1, 'run_recap', { ...r, flow: 'substack draft' });
  assert.equal(s2.recaps.length, 1);
  assert.equal(s2.recaps[0].flow, 'substack draft');
  assert.equal(v.applyEvent({}, 'run_recap', r).recaps.length, 1);
});

test('agent rows and the Welcome headline', () => {
  const agent = (o) => ({ id: 'x', present: true, mcp: false, skill: { installed: false }, ...o });
  assert.equal(v.agentState(agent({ present: false })), 'not_found');
  assert.equal(v.agentState(agent({})), 'not_connected');
  assert.equal(v.agentState(agent({ mcp: true })), 'not_connected', 'the skill is missing');
  assert.equal(v.agentState(agent({ mcp: true, skill: { installed: true } })), 'connected');
  assert.equal(v.agentState(agent({ mcp: true, skill: null })), 'connected', 'Antigravity: MCP only');
  assert.equal(v.agentState(agent({ mcp: null, skill: { installed: true } })), 'connected', 'Cursor: skill only');
  assert.equal(v.agentParts(agent({})), 'MCP · skill');
  assert.equal(v.agentParts(agent({ skill: null })), 'MCP');
  assert.equal(v.agentParts(agent({ mcp: null })), 'skill');

  const on = agent({ mcp: true, skill: { installed: true } });
  assert.equal(v.welcomeState([on, agent({})], true), 'connecting');
  assert.equal(v.welcomeState([agent({ present: false })], false), 'none_found');
  assert.equal(v.welcomeState([], false), 'none_found');
  assert.equal(v.welcomeState([on, agent({ present: false })], false), 'connected');
  assert.equal(v.welcomeState([on, agent({})], false), 'partial');
  assert.equal(v.welcomeState([agent({})], false), 'not_connected');

  assert.deepEqual(v.agentErrors([
    { id: 'claude', steps: [{ what: 'mcp add', error: 'no auth' }, { what: 'skill install', error: 'later' }] },
    { id: 'codex', steps: [{ what: 'mcp add' }] },
  ]), { claude: 'no auth' });
});

test('overview helpers: agent colors by entity, ≈, percent, minutes, when', () => {
  assert.equal(v.agentColor('Claude Code'), 'var(--agent-1)');
  assert.equal(v.agentColor('Codex'), 'var(--agent-2)');
  assert.equal(v.agentColor('Unknown'), 'var(--agent-other)');
  assert.equal(v.approx(true, '$0.37'), '≈$0.37');
  assert.equal(v.approx(false, '$0.37'), '$0.37');
  assert.equal(v.fmtPct(0.846), '85%');
  assert.equal(v.fmtPct(null), '–');
  assert.equal(v.fmtMinutes(42.4), '42 min');
  assert.equal(v.fmtMinutes(210), '3.5 h');
  assert.equal(v.fmtMinutes(120), '2 h');
  const now = new Date(2026, 11, 3, 16, 40).getTime();
  assert.equal(v.fmtWhen(new Date(2026, 11, 3, 9, 5).getTime(), now), '09:05');
  assert.equal(v.fmtWhen(new Date(2026, 11, 1, 9, 5).getTime(), now), 'Tue 09:05');
  assert.equal(v.fmtWhen(new Date(2026, 10, 12, 9, 5).getTime(), now), 'Nov 12');
  assert.equal(v.fmtWhen(null, now), '–');
  assert.deepEqual(v.PERIODS.map((p) => p.value), ['today', '7d', '30d', 'all']);
});

test('stackDays: segments in slot order, nice axis max, agents with nothing dropped', () => {
  const days = [
    { day: '2026-12-01', tasks: 3, cost_usd: 0.5, by_agent: [{ agent: 'Codex', tasks: 1, cost_usd: 0.1 }, { agent: 'Claude Code', tasks: 2, cost_usd: 0.4 }] },
    { day: '2026-12-02', tasks: 0, cost_usd: 0, by_agent: [{ agent: 'Gemini CLI', tasks: 0, cost_usd: 0 }] },
    { day: '2026-12-03', tasks: 7, cost_usd: 1.3, by_agent: [{ agent: 'Standalone', tasks: 7, cost_usd: 1.3 }] },
  ];
  const s = v.stackDays(days, 'tasks');
  assert.deepEqual(s.agents, ['Claude Code', 'Codex', 'Standalone']);
  assert.deepEqual(s.cols[0].segs.map((x) => x.agent), ['Claude Code', 'Codex']);
  assert.deepEqual(s.cols[1].segs, []);
  assert.equal(s.max, 8);
  assert.deepEqual(s.ticks.map((t) => +t.toFixed(2)), [2.67, 5.33, 8]);
  assert.equal(v.stackDays(days, 'cost_usd').max, 1.5);
  assert.equal(v.stackDays([], 'tasks').max, 1);
  assert.equal(v.niceMax(0.37), 0.4);
  assert.equal(v.niceMax(1100), 1500);
});

test('outcome shares and the empty overview', () => {
  assert.deepEqual(v.outcomeShares({ done: 3, failed: 1, stopped: 0 }),
    [{ outcome: 'done', share: 0.75, n: 3 }, { outcome: 'failed', share: 0.25, n: 1 }]);
  assert.deepEqual(v.outcomeShares({ done: 0, failed: 0, stopped: 0 }), []);
  assert.ok(v.overviewEmpty({ tiles: { tasks: { total: 0 } }, tasks: [] }));
  assert.ok(!v.overviewEmpty({ tiles: { tasks: { total: 1 } }, tasks: [{}] }));
});

test('uploadDirError: absolute or ~/ folders, never the root or the home folder', () => {
  for (const ok of ['~/Documents/cv', '/srv/uploads', '~/Downloads/']) assert.equal(v.uploadDirError(ok), null, ok);
  for (const bad of ['', '  ', 'cv', './cv', '/', '//', '~', '~/']) assert.ok(v.uploadDirError(bad), bad);
  assert.deepEqual(Object.keys(v.settingsErrors({ providers: [], tiers: {}, upload_dirs: ['~/cv', '/'] })), ['upload:/']);
});

test('settingsPatch: Save sends only the permissions this page changed, so a stale page never undoes another change', () => {
  const loaded = {
    read_agent_logs: true, approvals_mode: 'ask', trusted_sites: ['a.test'], native_dialog: false, upload_dirs: [],
    agents: [{ id: 'claude', label: 'Claude Code', access: 'act' }, { id: 'codex', label: 'Codex', access: 'act' }],
    profile_keys: ['email'],
  };
  // Approvals were turned off in the extension since this page loaded; the user only edits usage.
  const p = v.settingsPatch({ ...loaded, read_agent_logs: false }, loaded);
  assert.deepEqual(p, { read_agent_logs: false });
  const changed = v.settingsPatch({ ...loaded, approvals_mode: 'off', agents: [loaded.agents[0], { ...loaded.agents[1], access: 'read' }] }, loaded);
  assert.equal(changed.approvals_mode, 'off');
  assert.deepEqual(changed.agents, [{ id: 'codex', label: 'Codex', access: 'read' }]);
  assert.ok(!('trusted_sites' in changed) && !('profile_keys' in changed));
});

test('settingsPatch: a section saves only its own fields; providers and tiers go together', () => {
  const loaded = {
    approvals_mode: 'ask', trusted_sites: [], any_tab: false, allowlist: { default_origins: [] },
    providers: [{ id: 'a', kind: 'openai' }], tiers: { cheap: 'auto', top: 'auto', vision: 'auto' },
    agents: [{ id: 'codex', label: 'Codex', access: 'act' }],
  };
  const draft = { ...loaded, approvals_mode: 'off', any_tab: true, tiers: { ...loaded.tiers, top: 'a/m' }, agents: [{ id: 'codex', label: 'Codex', access: 'off' }] };
  assert.deepEqual(v.settingsPatch(draft, loaded, v.SECTIONS.tabs), { any_tab: true });
  assert.deepEqual(v.settingsPatch(draft, loaded, v.SECTIONS.approvals), { approvals_mode: 'off' });
  assert.deepEqual(v.settingsPatch(draft, loaded, v.SECTIONS.models), { providers: loaded.providers, tiers: draft.tiers });
  assert.deepEqual(v.settingsPatch(draft, loaded, v.SECTIONS.agents), { agents: [{ id: 'codex', label: 'Codex', access: 'off' }] });
  assert.deepEqual(v.settingsPatch(loaded, loaded, v.SECTIONS.sites), {});
});
