// Each page rendered with mock data (see render.js): what it shows, empty states, and the merges.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { load, render, sync } = require('./render.js');
const { overview } = require('../src/lib/mock.js');

const fx = (name) => JSON.parse(fs.readFileSync(path.join(__dirname, '..', 'mock', name + '.json'), 'utf8'));
const NOW = fx('overview').now_ms;
const BA = load(['pages/Overview.jsx', 'pages/Approvals.jsx', 'pages/Activity.jsx', 'pages/Welcome.jsx', 'pages/Agents.jsx']);

test('Overview: tiles, chart, tasks and sites from /api/overview', () => {
  const o = overview(fx('overview'), '7d', NOW);
  const out = render(BA, 'Overview', { api: { overview: () => sync(o) } });
  for (const s of ['Overview', 'Today', '7 days', '30 days', 'All', 'Tasks', 'Spend', 'Approvals', 'Saved by replays', 'Tasks per day', 'Top sites', 'Recent tasks']) {
    assert.ok(out.includes(s), `missing ${s}`);
  }
  assert.ok(out.includes(String(o.tiles.tasks.total)));
  assert.ok(out.includes(`${Math.round(o.tiles.tasks.success_rate * 100)}% succeeded`));
  assert.ok(out.includes(BA.view.fmtUsd(o.tiles.tokens.cost_usd)));
  assert.ok(out.includes(o.tasks[0].title), 'newest task listed');
  assert.ok(out.includes(o.sites[0].site));
  assert.ok(out.includes('Claude Code') && out.includes('not connected'), 'agents strip');
  assert.ok(out.includes('recap →'));
  // Gemini CLI has no logs in the fixture: its figures are marked and the tile says why.
  assert.ok(o.tiles.tokens.estimated);
  assert.match(out, /\[title=includes estimates: where an agent's logs couldn't be read[^\]]*\]≈\$/);
  assert.match(out, /\[title=estimated: each replayed step[^\]]*\]≈\$/, 'saved $ is always an estimate');
  assert.ok(!out.includes('Show fewer') && out.includes(`Show all ${o.tasks.length}`));
});

test('Overview: exact figures carry no ≈', () => {
  const o = overview({ ...fx('overview'), tasks: fx('overview').tasks.filter((t) => !t.estimated) }, '30d', NOW);
  assert.equal(o.tiles.tokens.estimated, false);
  const out = render(BA, 'Overview', { api: { overview: () => sync(o) } });
  assert.doesNotMatch(out, /couldn't be read/);
});

test('Overview: real empty state, not a page of zeros', () => {
  const agents = fx('overview').agents.map((a) => ({ ...a, last_used_ms: null }));
  const o = overview({ ...fx('overview'), agents, tasks: [] }, '7d', NOW);
  const out = render(BA, 'Overview', { api: { overview: () => sync(o) } });
  assert.ok(out.includes('No tasks yet: ask your agent to do something on a website'));
  assert.ok(!out.includes('Recent tasks') && !out.includes('Tasks per day'));

  const none = overview({ ...fx('overview'), agents: agents.map((a) => ({ ...a, connected: false })), tasks: [] }, 'all', NOW);
  assert.ok(render(BA, 'Overview', { api: { overview: () => sync(none) } }).includes('Connect your agents'));

  // Used before, nothing today: say so and offer all time.
  const today = overview({ ...fx('overview'), tasks: [] }, 'today', NOW);
  const t = render(BA, 'Overview', { api: { overview: () => sync(today) }, params: { period: 'today' } });
  assert.ok(t.includes('No tasks today') && t.includes('Show all time'));
});

test('Approvals: pending confirmations and the remembered buttons moved from Settings', () => {
  const out = render(BA, 'Approvals', {
    api: { learned: () => sync(fx('learned')) },
    live: { confirmations: fx('confirmations'), recaps: [] },
  });
  assert.ok(out.includes(`${fx('confirmations').length} pending`));
  assert.ok(out.includes(fx('confirmations')[0].summary));
  assert.ok(out.includes('Remembered buttons'));
  assert.ok(out.includes(fx('learned')[0].name));
  const empty = render(BA, 'Approvals', { api: { learned: () => sync([]) } });
  assert.ok(empty.includes('nothing waiting') && empty.includes('nothing remembered yet'));
});

test('Activity: recaps by default, audit log with filters, one filter box', () => {
  const api = { recaps: () => sync({ recaps: fx('recaps') }), audit: () => sync({ entries: fx('audit'), total: fx('audit').length }) };
  const recaps = render(BA, 'Activity', { api });
  assert.ok(recaps.includes(fx('recaps')[0].title));
  assert.ok(recaps.includes('[aria-label=Filter]'));
  assert.ok(!recaps.includes('[aria-label=Kind]'));
  const audit = render(BA, 'Activity', { api, params: { view: 'audit' } });
  assert.ok(audit.includes(`${fx('audit').length} of ${fx('audit').length}`));
  assert.ok(audit.includes('[aria-label=Kind]') && audit.includes('[aria-label=Outcome]'));
  assert.ok(audit.includes(fx('audit')[0].summary));
  assert.ok(render(BA, 'Activity', { api: { recaps: () => sync({ recaps: [] }) } }).includes('no finished tasks yet'));
});

test('Agents: the agents card plus Chrome mode and tabs', () => {
  const connection = fx('connection');
  const out = render(BA, 'Agents', { api: { agents: () => sync(fx('agents')) }, live: { confirmations: [], connection } });
  for (const s of ['Agents', 'Chrome mode', 'Tabs', connection.tabs[0].title]) assert.ok(out.includes(s), `missing ${s}`);
  const off = render(BA, 'Agents', { api: {}, live: { confirmations: [], connection: null } });
  assert.ok(off.includes('no Chrome connection info yet'));
});

test('LiveRun: the attention banner shows each notice with its fix, and the check as before', () => {
  const LR = load(['pages/LiveRun.jsx']);
  const api = { runs: () => sync([]) };
  const at = (kind, message) => render(LR, 'LiveRun', { api, live: { run: null, confirmations: [], recaps: [], attention: [{ id: 4, kind, site: 'docs.test', message, tab_id: 7 }] } });
  const allow = at('allowlist', 'Blocked by your allowlist: docs.test.');
  assert.ok(allow.includes('Druzhe needs you: Blocked by your allowlist: docs.test.') && allow.includes('Allow this site'));
  const hand = at('restricted_page', "Chrome doesn't let extensions control this page. Please do this step yourself.");
  assert.ok(hand.includes('Please do this step yourself.') && hand.includes('Done, continue'));
  for (const [kind, message] of [['file_access', "Druzhe can't attach files. Turn on 'Allow access to file URLs' for Druzhe."], ['tab_access', 'Druzhe wants to use this tab.']]) {
    const out = at(kind, message);
    assert.ok(out.includes(message) && out.includes('Fix it in the Druzhe extension.'), kind);
    assert.ok(!out.includes('Allow this site') && !out.includes('Done, continue'), kind);
  }
  for (const kind of ['allowlist', 'restricted_page', 'file_access', 'tab_access', 'upload_folder']) assert.ok(at(kind, 'm').includes('Not now'), kind);
  const folder = at('upload_folder', 'Druzhe may only upload files from folders you allow: docs.test.');
  assert.ok(folder.includes('Allow this folder') && !folder.includes('Fix it in the Druzhe extension.'));
  const at2 = (site, message) => render(LR, 'LiveRun', { api, live: { run: null, confirmations: [], recaps: [], attention: [{ id: 4, kind: 'upload_folder', site, message, tab_id: 7 }] } });
  const none = at2('', 'Move the file into a folder like ~/Downloads, or add a folder in Settings.');
  assert.ok(none.includes('Move the file') && none.includes('Not now') && !none.includes('Allow this folder') && !none.includes('Fix it in'));
  const check = at('captcha', 'm');
  assert.ok(check.includes('solve the check on') && check.includes('Open docs.test') && !check.includes('Not now'));
  // A check and a notice open at once are both shown.
  const both = render(LR, 'LiveRun', { api, live: { run: null, confirmations: [], recaps: [], attention: [
    { id: 3, kind: 'captcha', site: 'shop.test', message: 'm', tab_id: 7 },
    { id: 4, kind: 'allowlist', site: 'docs.test', message: 'Blocked by your allowlist: docs.test.', tab_id: 7 },
  ] } });
  assert.ok(both.includes('shop.test') && both.includes('Allow this site'));
});

test('Settings: approvals with trusted sites and a guarded "Don\'t ask me", agent access, and profile keys without values', () => {
  const S = load(['pages/Settings.jsx']);
  const settings = fx('settings');
  const approvals = render(S, 'ApprovalsCard', { draft: settings, setDraft: () => {} });
  for (const s of ['Approvals', 'Trusted sites', 'news.ycombinator.com', '[aria-label=Remove news.ycombinator.com]', "[aria-label=Don't ask me (all sites)]", 'Also ask in a system dialog']) {
    assert.ok(approvals.includes(s), `missing ${s}`);
  }
  // The warning only shows once the switch is turned on; the draft changes only on its confirm.
  assert.ok(!approvals.includes('without asking you. Anything'));
  const off = render(S, 'ApprovalsCard', { draft: { ...settings, approvals_mode: 'off' }, setDraft: () => {} });
  assert.ok(off.includes('Approvals are off: Druzhe sends without asking'));

  const agents = render(S, 'AgentAccess', { agents: settings.agents, onChange: () => {} });
  for (const s of ['Claude Code', 'Codex', 'Other agents', 'Standalone runs (druzhe run)', '[aria-label=Codex access]', 'Read only']) {
    assert.ok(agents.includes(s), `missing ${s}`);
  }

  const data = render(S, 'YourData', { api: {}, keys: settings.profile_keys, onKeys: () => {}, toast: () => {} });
  for (const s of ['Your data', 'email', 'address.city', '••••••', '[aria-label=Show email]', '[aria-label=Delete phone]', 'Save value']) {
    assert.ok(data.includes(s), `missing ${s}`);
  }
  assert.ok(!data.includes('demo email'), 'no value before Show');
});

test('Settings: the upload folders card lists each folder with a remove button and an add field', () => {
  const S = load(['pages/Settings.jsx']);
  const out = render(S, 'UploadFolders', { dirs: ['~/Documents/cv', '/srv/uploads'], onChange: () => {} });
  for (const s of ['Upload folders', '~/Documents/cv', '[aria-label=Remove ~/Documents/cv]', '[aria-label=Remove /srv/uploads]', '[aria-label=Upload folder]', 'Add folder']) {
    assert.ok(out.includes(s), `missing ${s}`);
  }
  const empty = render(S, 'UploadFolders', { dirs: [], onChange: () => {} });
  assert.ok(empty.includes('No folders yet'));
});
