// The mock backend through the real client: keeps the fixtures in webui/mock on the API.md shapes.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { createClient, ApiError } = require('../src/lib/api.js');
const { createMockFetch } = require('../src/lib/mock.js');

const dir = path.join(__dirname, '..', 'mock');
const fixtures = Object.fromEntries(fs.readdirSync(dir).filter((f) => f.endsWith('.json'))
  .map((f) => [path.basename(f, '.json'), JSON.parse(fs.readFileSync(path.join(dir, f), 'utf8'))]));
const client = () => createClient({ fetch: createMockFetch(fixtures, { stepMs: 0 }) });

const has = (obj, keys) => keys.forEach((k) => assert.ok(k in obj, `missing ${k}`));

test('fixtures match the contract shapes', async () => {
  const api = client();
  const run = await api.currentRun();
  has(run, ['id', 'task', 'status', 'mode', 'started_at', 'totals', 'origin', 'steps', 'snapshot', 'has_screenshot']);
  for (const s of run.steps) has(s, ['n', 'at', 'tier', 'model', 'action', 'summary', 'status', 'input_tokens', 'output_tokens', 'cost_usd', 'duration_ms']);
  for (const c of await api.confirmations()) has(c, ['id', 'run_id', 'summary', 'origin', 'reason', 'action', 'unresolved']);
  for (const f of await api.flows()) has(f, ['id', 'name', 'version', 'url_patterns', 'vars', 'step_count']);
  const st = await api.status();
  assert.equal(st.pending_confirmations, fixtures.confirmations.length);
  has(await api.connection(), ['mode', 'status', 'tabs', 'extension']);
});

test('overview: the contract shape for every period; 400 for an unknown one', async () => {
  const api = client();
  const keys = (o) => Object.keys(o).sort();
  for (const period of ['today', '7d', '30d', 'all']) {
    const o = await api.overview(period);
    assert.equal(o.period, period);
    assert.deepEqual(keys(o), ['agents', 'by_day', 'from_ms', 'period', 'sites', 'tasks', 'tiles', 'to_ms', 'usage_source']);
    assert.deepEqual(keys(o.tiles.tokens), ['by_agent', 'cache_read', 'cache_write', 'cost_usd', 'estimated', 'input', 'output']);
    has(o.tiles.tasks, ['total', 'done', 'failed', 'stopped', 'success_rate']);
    has(o.tiles.approvals, ['asked', 'approved', 'denied', 'auto_allowed', 'median_answer_ms']);
    has(o.tiles.saved, ['flow_replays', 'model_calls_saved', 'cost_saved_usd', 'browser_minutes']);
    assert.ok(o.tasks.length <= 50 && o.sites.length <= 10);
    for (const t of o.tasks) {
      assert.deepEqual(keys(t), ['agent', 'approvals', 'cost_usd', 'duration_ms', 'ended_ms', 'estimated', 'flow', 'id', 'outcome', 'recap_id', 'sites', 'started_ms', 'steps', 'title', 'tokens_in', 'tokens_out']);
      assert.ok(t.started_ms >= o.from_ms && t.started_ms <= o.to_ms);
    }
    assert.ok(o.tasks.every((t, i) => !i || o.tasks[i - 1].started_ms >= t.started_ms), 'newest first');
    for (const d of o.by_day) has(d, ['day', 'tasks', 'cost_usd', 'by_agent']);
    assert.equal(o.by_day.reduce((n, d) => n + d.tasks, 0), o.tiles.tasks.total);
  }
  assert.equal((await api.overview('today')).by_day.length, 1);
  assert.equal((await api.overview('7d')).by_day.length, 7);
  await assert.rejects(api.overview('year'), (e) => e.status === 400);
});

test('flow vars, export, import, run, delete', async () => {
  const api = client();
  const d = await api.setVarDefaults('f-greenhouse-apply', { cv: '/tmp/cv.pdf' });
  assert.deepEqual(d.var_defaults, { cv: '/tmp/cv.pdf' });
  await assert.rejects(api.setVarDefaults('f-greenhouse-apply', { nope: 1 }), (e) => e.status === 400);
  await assert.rejects(api.runFlow('f-greenhouse-apply', {}), /missing vars: source/);
  const { run_id } = await api.runFlow('f-greenhouse-apply', { source: 'Referral' });
  const run = await api.currentRun();
  assert.equal(run.id, run_id);
  assert.equal(run.totals.llm_calls, 0);
  assert.equal(run.status, 'waiting_confirm');
  assert.ok(run.steps.some((s) => JSON.stringify(s.action).includes('Referral')));

  const flow = await api.exportFlow('f-substack-draft');
  await assert.rejects(api.importFlow(flow), (e) => e.status === 409);
  const s = await api.importFlow({ ...flow, version: flow.version + 1 });
  assert.equal(s.version, flow.version + 1);
  await assert.rejects(api.importFlow({ name: 'x' }), (e) => e.status === 400);
  await api.deleteFlow('f-substack-draft');
  assert.ok(!(await api.flows()).some((f) => f.id === 'f-substack-draft'));
  await assert.rejects(api.flow('f-substack-draft'), (e) => e instanceof ApiError && e.status === 404);
});

test('confirmations resolve once', async () => {
  const api = client();
  const [c] = await api.confirmations();
  await assert.rejects(api.decide(c.id, 'maybe'), (e) => e.status === 400);
  await api.decide(c.id, 'deny');
  assert.ok(!(await api.confirmations()).some((x) => x.id === c.id));
  await assert.rejects(api.decide(c.id, 'approve'), (e) => e.status === 404);
});

test('confirmations take a remember choice', async () => {
  const api = client();
  const [a, b] = await api.confirmations();
  await assert.rejects(api.decide(a.id, 'approve', 'never'), (e) => e.status === 400);
  assert.deepEqual(await api.decide(a.id, 'approve', 'allow'), { id: a.id, decision: 'approve' });
  assert.deepEqual(await api.decide(b.id, 'deny', 'ask'), { id: b.id, decision: 'deny' });
});

test('learned buttons list and forget', async () => {
  const api = client();
  const list = await api.learned();
  assert.equal(list.length, fixtures.learned.length);
  for (const l of list) {
    has(l, ['key', 'origin', 'role', 'name', 'kind', 'seen']);
    assert.ok(['ui_only', 'commits'].includes(l.kind));
    assert.ok(l.user === undefined || ['allow', 'ask'].includes(l.user));
  }
  await api.forgetLearned(list[1].key);
  assert.ok(!(await api.learned()).some((l) => l.key === list[1].key));
  await assert.rejects(api.forgetLearned(list[1].key), (e) => e.status === 404);
});

test('audit filters server-side', async () => {
  const api = client();
  const all = await api.audit({});
  const denied = await api.audit({ outcome: 'denied' });
  assert.equal(all.total, fixtures.audit.length);
  assert.ok(denied.entries.length > 0 && denied.entries.every((e) => e.outcome === 'denied'));
});

test('settings reject raw keys; connection mode', async () => {
  const api = client();
  const s = await api.settings();
  await assert.rejects(api.saveSettings({ ...s, providers: [{ ...s.providers[0], api_key: 'sk-ant-raw' }] }), (e) => e.status === 400);
  const saved = await api.saveSettings({ ...s, tiers: { ...s.tiers, cheap: 'auto' } });
  assert.equal(saved.tiers.cheap, 'auto');
  const c = await api.setConnectionMode('extension');
  assert.equal(c.status, 'not_set_up');
  const a = await api.attachTab('T3');
  assert.deepEqual(a.tabs.filter((t) => t.owner).map((t) => [t.id, t.owner]), [['T1', 'agent'], ['T2', 'user'], ['T3', 'user']]);
  const r = await api.releaseTab('T1');
  assert.deepEqual(r.tabs.map((t) => t.id), ['T2', 'T3'], 'an agent tab is closed');
  assert.equal((await api.releaseTab('T2')).tabs.find((t) => t.id === 'T2').owner, null, 'a user tab is released');
  // A section's save keeps the rest.
  const tabs = await api.saveSettings({ any_tab: true });
  assert.equal(tabs.any_tab, true);
  assert.deepEqual(tabs.providers, saved.providers);
});

test('mock event stream replays scripted run steps', async () => {
  const api = createClient({ fetch: createMockFetch(fixtures, { stepMs: 1 }) });
  const got = [];
  await new Promise((resolve) => {
    const sub = api.events((type, data) => {
      got.push(type);
      if (got.length === fixtures.events.length) { sub.close(); resolve(); }
    });
  });
  assert.deepEqual(got, fixtures.events.map((e) => e.event));
  const run = await api.currentRun();
  assert.equal(run.status, 'waiting_confirm');
  assert.equal(run.steps.length, fixtures.run.steps.length + 2);
});

test('mock times are rebased to now', async () => {
  const run = await client().currentRun();
  const age = Date.now() / 1000 - run.started_at;
  assert.ok(age >= 100 && age < 200, `age ${age}`);
  assert.equal(fixtures.run.started_at, 1764590400); // fixtures themselves untouched
});

test('attention: none by default, served when a fixture raises some', async () => {
  assert.deepEqual(await client().attention(), []);
  const att = [{ id: 1, kind: 'captcha', site: 'shop.test', message: 'Solve the check', tab_id: 3 }];
  const api = createClient({ fetch: createMockFetch({ ...fixtures, attention: att }, { stepMs: 0 }) });
  assert.deepEqual(await api.attention(), att);
});

test('recaps: newest first; a finished flow run adds one with 0 tokens', async () => {
  const api = client();
  const { recaps: list } = await api.recaps();
  assert.equal(list.length, fixtures.recaps.length);
  for (const r of list) has(r, ['task_id', 'title', 'steps', 'wall_ms', 'ended_at']);
  assert.ok(list.every((r, i) => !i || list[i - 1].ended_at >= r.ended_at));
  await api.runFlow('f-substack-draft', {});
  const { recaps: [top] } = await api.recaps();
  assert.equal(top.tokens, 0);
  assert.equal(top.flow, 'substack save draft');
});

test('flow schedules: set, clear, reject bad specs', async () => {
  const api = client();
  const s = await api.setSchedule('f-substack-draft', 'daily 09:00');
  assert.equal(s.schedule, 'daily 09:00');
  assert.equal((await api.flows()).find((f) => f.id === 'f-substack-draft').schedule, 'daily 09:00');
  assert.equal((await api.flow('f-substack-draft')).schedule, 'daily 09:00');
  await assert.rejects(api.setSchedule('f-substack-draft', 'weekly'), (e) => e.status === 400);
  await assert.rejects(api.setSchedule('nope', 'hourly'), (e) => e.status === 404);
  assert.equal((await api.setSchedule('f-substack-draft', null)).schedule, null);
});

test('a held click shows what it would send', async () => {
  const c = (await client().confirmations()).find((x) => x.sending);
  has(c.sending, ['method', 'url', 'fields', 'truncated']);
  for (const f of c.sending.fields) has(f, ['name', 'value']);
});

test('agents connect on first run and disconnect by name', async () => {
  const api = client();
  const before = await api.agents();
  assert.equal(before.first_run, true);
  for (const a of before.agents) has(a, ['id', 'label', 'present', 'mcp', 'old_mcp', 'skill', 'hint']);
  const after = await api.connectAgents();
  assert.equal(after.first_run, false);
  assert.deepEqual(after.results.map((r) => r.id), ['claude', 'codex', 'gemini']);
  assert.ok(after.agents.filter((a) => a.present).every((a) => a.mcp && a.skill.installed));
  await assert.rejects(api.disconnectAgents([]), (e) => e.status === 400);
  await assert.rejects(api.connectAgents(['nope']), (e) => e.status === 400);
  const off = await api.disconnectAgents(['codex']);
  assert.equal(off.agents.find((a) => a.id === 'codex').mcp, false);
});

test('attention fix and decline: only open notices, which then resolve', async () => {
  const check = { id: 3, kind: 'captcha', site: 'shop.test', message: 'm', tab_id: 7 };
  const allow = { id: 4, kind: 'allowlist', site: 'docs.test', message: 'Blocked by your allowlist: docs.test.', tab_id: 7 };
  const api = createClient({ fetch: createMockFetch({ ...fixtures, attention: [check, allow] }, { stepMs: 0 }) });
  await assert.rejects(api.fixAttention(5), /no open notice 5/);
  await assert.rejects(api.declineAttention(3), /no open notice 3/);
  assert.deepEqual(await api.fixAttention(4), { fixed: 4 });
  assert.deepEqual(await api.attention(), [check]);
  const tab = { ...allow, kind: 'tab_access', message: 'Druzhe wants to use this tab.' };
  const api2 = createClient({ fetch: createMockFetch({ ...fixtures, attention: [tab] }, { stepMs: 0 }) });
  await assert.rejects(api2.fixAttention(4), /fixed in Chrome/);
  assert.deepEqual(await api2.declineAttention(4), { declined: 4 });
  assert.deepEqual(await api2.attention(), []);
});

test('upload folders: "Allow this folder" adds the offered folder; none offered is a 400', async () => {
  const offered = { id: 4, kind: 'upload_folder', site: '~/Downloads', message: 'Druzhe may only upload files from folders you allow: ~/Downloads.', tab_id: 7 };
  const none = { id: 5, kind: 'upload_folder', site: '', message: 'Move the file into a folder like ~/Downloads, or add a folder in Settings.', tab_id: 7 };
  const api = createClient({ fetch: createMockFetch({ ...fixtures, attention: [offered, none] }, { stepMs: 0 }) });
  await assert.rejects(api.fixAttention(5), /no folder to allow/);
  assert.deepEqual(await api.fixAttention(4), { fixed: 4 });
  assert.deepEqual((await api.settings()).upload_dirs, ['~/Documents/cv', '~/Downloads']);
  const s = await api.settings();
  await assert.rejects(api.saveSettings({ ...s, upload_dirs: ['/'] }), (e) => e.status === 400);
  const saved = await api.saveSettings({ ...s, upload_dirs: ['~/Downloads'] });
  assert.deepEqual(saved.upload_dirs, ['~/Downloads']);
});
