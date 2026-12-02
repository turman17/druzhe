const test = require('node:test');
const assert = require('node:assert/strict');
const { readToken, query, createSSEParser, createClient, ApiError } = require('../src/lib/api.js');

function memStorage(init) {
  const m = new Map(Object.entries(init || {}));
  return { getItem: (k) => (m.has(k) ? m.get(k) : null), setItem: (k, v) => m.set(k, String(v)), m };
}

// Records calls and answers from a queue of [status, body] pairs.
function fakeFetch(replies) {
  const calls = [];
  const fn = async (url, init) => {
    calls.push({ url, init });
    const [status, body] = replies.shift() || [200, {}];
    return new Response(typeof body === 'string' ? body : JSON.stringify(body), { status });
  };
  fn.calls = calls;
  return fn;
}

test('readToken takes the fragment, stores it and strips it from the URL', () => {
  const storage = memStorage();
  const replaced = [];
  const loc = { hash: '#token=abc123', pathname: '/', search: '?page=flows' };
  const t = readToken(loc, storage, { replaceState: (s, t2, url) => replaced.push(url) });
  assert.equal(t, 'abc123');
  assert.equal(storage.getItem('ba-token'), 'abc123');
  assert.deepEqual(replaced, ['/?page=flows']);
});

test('readToken falls back to storage and ignores a token in the query', () => {
  assert.equal(readToken({ hash: '', pathname: '/', search: '?token=leak' }, memStorage({ 'ba-token': 'kept' }), null), 'kept');
  assert.equal(readToken({ hash: '', pathname: '/', search: '?token=leak' }, memStorage(), null), '');
});

test('readToken survives a throwing storage', () => {
  const bad = { getItem() { throw new Error('denied'); }, setItem() { throw new Error('denied'); } };
  assert.equal(readToken({ hash: '#token=x', pathname: '/', search: '' }, bad, null), 'x');
  assert.equal(readToken({ hash: '', pathname: '/', search: '' }, bad, null), '');
});

test('query drops empty values and encodes the rest', () => {
  assert.equal(query({ q: 'a b', kind: '', outcome: null, limit: 200 }), '?q=a+b&limit=200');
  assert.equal(query({}), '');
});

test('requests send the Bearer header, never the token in the URL', async () => {
  const f = fakeFetch([[200, { run: null }], [200, { id: 'c1', decision: 'approve' }]]);
  const api = createClient({ token: 'tok', fetch: f });
  assert.equal(await api.currentRun(), null);
  await api.decide('c1', 'approve');
  for (const c of f.calls) {
    assert.equal(c.init.headers.authorization, 'Bearer tok');
    assert.ok(!c.url.includes('tok'));
  }
  assert.equal(f.calls[1].url, '/api/confirmations/c1');
  assert.equal(f.calls[1].init.method, 'POST');
  assert.equal(f.calls[1].init.headers['content-type'], 'application/json');
  assert.deepEqual(JSON.parse(f.calls[1].init.body), { decision: 'approve' });
  assert.equal(f.calls[0].init.body, undefined);
});

test('decide sends remember only when given', async () => {
  const f = fakeFetch([[200, {}], [200, {}], [200, {}]]);
  const api = createClient({ fetch: f });
  await api.decide('c1', 'approve', 'allow');
  await api.decide('c1', 'deny', undefined);
  await api.forgetLearned('https://a.test|button|publish now');
  assert.deepEqual(JSON.parse(f.calls[0].init.body), { decision: 'approve', remember: 'allow' });
  assert.deepEqual(JSON.parse(f.calls[1].init.body), { decision: 'deny' });
  assert.equal(f.calls[2].init.method, 'DELETE');
  assert.equal(f.calls[2].url, '/api/learned/https%3A%2F%2Fa.test%7Cbutton%7Cpublish%20now');
});

test('path segments are encoded', async () => {
  const f = fakeFetch([[200, {}]]);
  await createClient({ fetch: f }).flow('a/b c');
  assert.equal(f.calls[0].url, '/api/flows/a%2Fb%20c');
});

test('errors carry status and the server message', async () => {
  const api = createClient({ token: 't', fetch: fakeFetch([[401, { error: 'bad token' }], [500, 'boom']]) });
  await assert.rejects(api.flows(), (e) => e instanceof ApiError && e.status === 401 && e.message === 'bad token');
  await assert.rejects(api.flows(), (e) => e.status === 500 && e.message === 'boom');
});

test('a network failure becomes an offline ApiError with status 0', async () => {
  const api = createClient({ fetch: async () => { throw new TypeError('fetch failed'); } });
  await assert.rejects(api.status(), (e) => e instanceof ApiError && e.status === 0);
});

test('SSE parser handles split chunks, CRLF, comments and multi-line data', () => {
  const got = [];
  const p = createSSEParser((type, data, id) => got.push([type, data, id]));
  p.feed(': ping\n\nevent: run_step\nda');
  p.feed('ta: {"run_id":"r1",\r\ndata: "n":2}\r');
  p.feed('\n\r\nid: 7\ndata: hello\n\n');
  p.feed('event: x\n'); // incomplete, not dispatched
  assert.deepEqual(got, [['run_step', { run_id: 'r1', n: 2 }, null], ['message', 'hello', '7']]);
});

test('events() streams parsed events with the Bearer header and stops on 401', async () => {
  const enc = new TextEncoder();
  const body = new ReadableStream({
    start(c) {
      c.enqueue(enc.encode('event: connection\ndata: {"status":"connected"}\n\n'));
      c.close();
    },
  });
  const calls = [];
  const replies = [new Response(body, { status: 200 }), new Response('', { status: 401 })];
  const f = async (url, init) => { calls.push(init); return replies.shift(); };
  const events = [];
  const errors = [];
  await new Promise((resolve) => {
    createClient({ token: 'tok', fetch: f, retryMs: 1 }).events(
      (type, data) => events.push([type, data]),
      (e) => { errors.push(e && e.status); if (e) resolve(); },
    );
  });
  assert.deepEqual(events, [['connection', { status: 'connected' }]]);
  assert.deepEqual(errors, [null, 401]);
  assert.equal(calls.length, 2);
  assert.ok(calls.every((c) => c.headers.authorization === 'Bearer tok'));
});

test('screencast() streams frame events from the current run with the Bearer header', async () => {
  const enc = new TextEncoder();
  const body = new ReadableStream({
    start(c) {
      c.enqueue(enc.encode(': ping\n\nevent: frame\ndata: {"jpeg":"/9j/","width":800,"height":600,"at":1}\n\n'));
      c.close();
    },
  });
  const calls = [];
  const replies = [new Response(body, { status: 200 }), new Response('', { status: 401 })];
  const f = async (url, init) => { calls.push([url, init]); return replies.shift(); };
  const frames = [];
  await new Promise((resolve) => {
    createClient({ token: 'tok', fetch: f, retryMs: 1 }).screencast(
      (fr) => frames.push(fr),
      (e) => { if (e) resolve(); },
    );
  });
  assert.deepEqual(frames, [{ jpeg: '/9j/', width: 800, height: 600, at: 1 }]);
  assert.equal(calls[0][0], '/api/runs/current/screencast');
  assert.equal(calls[0][1].headers.authorization, 'Bearer tok');
});

test('recordingUrl is null when the run has no recording', async () => {
  const api = createClient({ fetch: fakeFetch([[404, { error: 'no recording' }]]) });
  assert.equal(await api.recordingUrl('r 1'), null);
});
