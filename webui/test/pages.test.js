// Each page rendered with mock data (see render.js): what it shows, empty states, and the merges.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { load, render, sync, tree, find } = require('./render.js');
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

test('Agents: the agents card plus Chrome mode, and tabs link to Settings', () => {
  const connection = fx('connection');
  const go = [];
  const props = { api: { agents: () => sync(fx('agents')) }, live: { confirmations: [], connection }, go: (...a) => go.push(a) };
  const out = render(BA, 'Agents', props);
  for (const s of ['Agents', 'Chrome mode', 'Tabs', '2 in use', 'Settings › Tabs']) assert.ok(out.includes(s), `missing ${s}`);
  assert.ok(!out.includes(connection.tabs[0].title), 'the tab list moved to Settings');
  find(tree(BA, 'Agents', props), (p, n) => n.type === 'button' && /Settings › Tabs/.test(JSON.stringify(n.children))).props.onClick();
  assert.equal(JSON.stringify(go), JSON.stringify([['settings', { section: 'tabs' }]]));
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
  for (const s of ['Folders', '~/Documents/cv', '[aria-label=Remove ~/Documents/cv]', '[aria-label=Remove /srv/uploads]', '[aria-label=Upload folder]', 'Add folder']) {
    assert.ok(out.includes(s), `missing ${s}`);
  }
  const empty = render(S, 'UploadFolders', { dirs: [], onChange: () => {} });
  assert.ok(empty.includes('No folders yet'));
});

test('Settings: one page, its sections in order, models collapsed', () => {
  const S = load(['pages/Settings.jsx']);
  const out = render(S, 'Settings', { api: { settings: () => sync(fx('settings')) }, live: { connection: fx('connection') } });
  const order = ['Approvals', 'Agents', 'Sites', 'Folders', 'Your data', 'Tabs', 'Updates', 'Token usage', 'Models (standalone runs)'];
  const body = out.slice(out.indexOf('Models') + 'Models'.length);
  const at = order.map((t) => body.indexOf(`${t}\n`));
  assert.ok(at.every((i) => i >= 0), `missing a section: ${order.filter((_, k) => at[k] < 0)}`);
  assert.deepEqual([...at].sort((a, b) => a - b), at, 'sections out of order');
  assert.ok(!out.includes('Allowlist defaults') && !out.includes('Upload folders'));
  assert.ok(!out.includes('Ask before visiting'), 'no switch that does nothing');
  assert.match(out, /only needed for druzhe run with your own API keys/i);
  assert.ok(!out.includes('[aria-label=API key reference]'), 'models start collapsed');
  // Nothing changed yet: no section offers Save.
  assert.ok(!/\bSave\n/.test(out) && !out.includes('Save settings'));
});

test('Settings › Tabs: "Any tab" saves at once, and each tab in use can be taken back', () => {
  const S = load(['pages/Settings.jsx']);
  const saved = [];
  const released = [];
  const api = {
    settings: () => sync(fx('settings')),
    saveSettings: async (p) => { saved.push(p); return { ...fx('settings'), ...p }; },
    releaseTab: async (id) => { released.push(id); },
  };
  const connection = fx('connection');
  const props = { api, live: { connection } };
  const out = render(S, 'Settings', props);
  for (const s of ['[aria-label=Any tab]', `[aria-label=Close ${connection.tabs[0].title}]`, `[aria-label=Detach ${connection.tabs[1].title}]`, 'Other open tabs', connection.tabs[2].title, 'apply · ']) {
    assert.ok(out.includes(s), `missing ${s}`);
  }
  const t = tree(S, 'Settings', props);
  find(t, (p) => p['aria-label'] === 'Any tab').props.onChange({ target: { checked: true } });
  assert.equal(JSON.stringify(saved), '[{"any_tab":true}]', 'only any_tab is sent');
  const bg = find(t, (p) => p['aria-label'] === 'Work in the background');
  assert.equal(bg.props.checked, true, 'on by default');
  bg.props.onChange({ target: { checked: false } });
  assert.equal(JSON.stringify(saved[1]), '{"background":false}', 'only background is sent');
  const close = find(t, (p) => p['aria-label'] === 'Close tabs when done');
  assert.equal(close.props.checked, true, 'on by default');
  close.props.onChange({ target: { checked: false } });
  assert.equal(JSON.stringify(saved[2]), '{"close_tabs_when_done":false}', 'only close_tabs_when_done is sent');
  find(t, (p) => p['aria-label'] === `Detach ${connection.tabs[1].title}`).props.onClick();
  find(t, (p) => p['aria-label'] === `Close ${connection.tabs[0].title}`).props.onClick();
  assert.deepEqual(released, ['T2', 'T1']);
});

test('Settings › Updates: versions, Update when newer, the switches, and the unpacked extension hint', () => {
  const S = load(['pages/Settings.jsx']);
  const settings = fx('settings');
  const status = {
    current: '0.1.0', latest: '0.1.2', url: 'https://x.test/r', checked_at_ms: Date.now() - 7200e3, available: true,
    progress: null, error: null, check: true, auto_install: false, extension: { version: '0.0.9', unpacked: true }, extension_outdated: true,
  };
  const props = (st) => ({ api: {}, toast: () => {}, status: st, draft: settings, setDraft: () => {} });
  const out = render(S, 'UpdatesCard', props(status));
  for (const s of ['This version', '0.1.0', '0.1.2 (new)', '2h ago', 'Check now', 'Update to 0.1.2', "What's new", '[aria-label=Check for updates]', '[aria-label=Install updates by itself]', 'npm --prefix extension run build']) {
    assert.ok(out.includes(s), `missing ${s}`);
  }
  const same = render(S, 'UpdatesCard', props({ ...status, latest: '0.1.0', available: false, extension_outdated: false }));
  assert.ok(!same.includes('Update to') && !same.includes('(new)') && !same.includes('unpacked'));
  const busy = render(S, 'UpdatesCard', props({ ...status, progress: 'Updating to 0.1.2…' }));
  assert.ok(busy.includes('Updating to 0.1.2…') && !busy.includes('Update to 0.1.2'));
});

test('Settings: a section nav with an anchor per section, in page order; a section param marks one current', () => {
  const S = load(['pages/Settings.jsx']);
  const props = { api: { settings: () => sync(fx('settings')) }, live: { connection: fx('connection') } };
  const t = tree(S, 'Settings', props);
  const nav = find(t, (p, n) => n.type === 'nav');
  assert.equal(nav.props['aria-label'], 'Settings sections');
  const links = nav.children.flat().filter((n) => n && n.type === 'a');
  assert.deepEqual(links.map((a) => a.props.href), ['#approvals', '#agents', '#sites', '#folders', '#data', '#tabs', '#updates', '#usage', '#models']);
  assert.deepEqual(links.map((a) => a.children.join('')), ['Approvals', 'Agents', 'Sites', 'Folders', 'Your data', 'Tabs', 'Updates', 'Token usage', 'Models']);
  for (const a of links) assert.ok(find(t, (p, n) => n.type === 'section' && p.id === a.props.href.slice(1)), `no section for ${a.props.href}`);
  assert.equal(links.filter((a) => a.props['aria-current']).map((a) => a.props.href).join(), '#approvals');
  const tabs = find(tree(S, 'Settings', { ...props, params: { section: 'tabs' } }), (p, n) => n.type === 'nav');
  assert.equal(tabs.children.flat().filter((a) => a && a.props['aria-current']).map((a) => a.props.href).join(), '#tabs');
});

test('Settings: switches and agent access save at once, each sending only its own field', async () => {
  const S = load(['pages/Settings.jsx']);
  const saved = [];
  const api = { settings: () => sync(fx('settings')), saveSettings: async (p) => { saved.push(p); return { ...fx('settings'), ...p }; } };
  const t = tree(S, 'Settings', { api, live: { connection: fx('connection'), update: null } });
  for (const label of ['Also ask in a system dialog', "Don't ask me (all sites)", 'Any tab', 'Check for updates', 'Install updates by itself', "Read my agents' logs"]) {
    const sw = find(t, (p) => p['aria-label'] === label);
    assert.ok(sw, `missing switch ${label}`);
    assert.equal(sw.props.role, 'switch', label);
    assert.ok(find(t, (p, n) => n.type === 'label' && p.htmlFor === sw.props.id), `${label} has no tied label`);
  }
  find(t, (p) => p['aria-label'] === 'Also ask in a system dialog').props.onChange({ target: { checked: true } });
  find(t, (p) => p['aria-label'] === "Read my agents' logs").props.onChange({ target: { checked: false } });
  find(t, (p) => p['aria-label'] === 'Install updates by itself').props.onChange({ target: { checked: true } });
  const codex = find(t, (p) => p['aria-label'] === 'Codex access');
  codex.children.flat().find((b) => b.children.join('') === 'Off').props.onClick();
  // "Don't ask me" only asks to confirm: nothing is saved by the switch itself.
  find(t, (p) => p['aria-label'] === "Don't ask me (all sites)").props.onChange({ target: { checked: true } });
  await new Promise((r) => setTimeout(r, 0));
  assert.equal(JSON.stringify(saved), JSON.stringify([
    { native_dialog: true },
    { read_agent_logs: false },
    { updates: { check: true, auto_install: true } },
    { agents: [{ id: 'codex', label: 'Codex', access: 'off' }] },
  ]));
});

test('Settings: approvals off shows the amber state on the section', () => {
  const S = load(['pages/Settings.jsx']);
  const t = tree(S, 'ApprovalsCard', { draft: { ...fx('settings'), approvals_mode: 'off' }, setDraft: () => {} });
  assert.equal(find(t, (p, n) => n.type === 'section').props['data-tone'], 'warn');
  assert.ok(find(t, (p) => p['aria-label'] === "Don't ask me (all sites)").props.checked);
  assert.ok(render(S, 'ApprovalsCard', { draft: { ...fx('settings'), approvals_mode: 'off' }, setDraft: () => {} }).includes('Approvals off'));
});
