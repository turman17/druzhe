/* API client for the `druzhe ui` server (contract: webui/API.md). One module for REST + SSE.
   Auth: token from the URL fragment (#token=...), sent only as `Authorization: Bearer`.
   Mock mode swaps `fetch` for the in-memory backend in mock.js; everything else is shared. */
(function (root, factory) {
  if (typeof module === 'object' && module.exports) module.exports = factory();
  else (root.BA = root.BA || {}).api = factory();
})(typeof globalThis !== 'undefined' ? globalThis : this, function () {
  'use strict';

  const TOKEN_KEY = 'ba-token';

  class ApiError extends Error {
    constructor(status, message) {
      super(message);
      this.name = 'ApiError';
      this.status = status;
    }
  }

  // Reads `#token=...` (falling back to storage), remembers it, and strips it from the URL so it
  // doesn't linger in history or get copied. Returns '' when there is none.
  function readToken(loc, storage, history) {
    const hash = (loc && loc.hash ? loc.hash : '').replace(/^#/, '');
    const fromHash = new URLSearchParams(hash).get('token');
    if (fromHash) {
      try { storage && storage.setItem(TOKEN_KEY, fromHash); } catch (e) { /* private mode */ }
      if (history && history.replaceState) history.replaceState(null, '', loc.pathname + loc.search);
      return fromHash;
    }
    try { return (storage && storage.getItem(TOKEN_KEY)) || ''; } catch (e) { return ''; }
  }

  function query(params) {
    const q = new URLSearchParams();
    for (const [k, v] of Object.entries(params || {})) {
      if (v !== undefined && v !== null && v !== '') q.set(k, String(v));
    }
    const s = q.toString();
    return s ? '?' + s : '';
  }

  const seg = encodeURIComponent;

  // Incremental text/event-stream parser. feed() takes arbitrary chunks; onEvent(type, data, id)
  // fires per complete event, with `data` JSON-parsed when possible.
  function createSSEParser(onEvent) {
    let buf = '';
    let type = '';
    let data = [];
    let id = null;
    const dispatch = () => {
      if (data.length) {
        const raw = data.join('\n');
        let parsed = raw;
        try { parsed = JSON.parse(raw); } catch (e) { /* plain text payload */ }
        onEvent(type || 'message', parsed, id);
      }
      type = '';
      data = [];
    };
    return {
      feed(chunk) {
        buf += chunk;
        let nl;
        while ((nl = buf.search(/\r\n|\r|\n/)) >= 0) {
          const line = buf.slice(0, nl);
          // A lone trailing \r may be the first half of \r\n; wait for more input.
          if (buf[nl] === '\r' && nl === buf.length - 1) break;
          buf = buf.slice(nl + (buf.startsWith('\r\n', nl) ? 2 : 1));
          if (line === '') { dispatch(); continue; }
          if (line[0] === ':') continue;
          const c = line.indexOf(':');
          const field = c < 0 ? line : line.slice(0, c);
          let value = c < 0 ? '' : line.slice(c + 1);
          if (value[0] === ' ') value = value.slice(1);
          if (field === 'event') type = value;
          else if (field === 'data') data.push(value);
          else if (field === 'id') id = value;
        }
      },
    };
  }

  function createClient(opts) {
    const o = opts || {};
    const base = o.base || '';
    const token = o.token || '';
    const doFetch = o.fetch || ((...a) => globalThis.fetch(...a));
    const retryMs = o.retryMs == null ? 2000 : o.retryMs;

    function headers(extra) {
      const h = Object.assign({}, extra);
      if (token) h.authorization = 'Bearer ' + token;
      return h;
    }

    async function request(method, path, body) {
      const init = { method, headers: headers(body === undefined ? {} : { 'content-type': 'application/json' }) };
      if (body !== undefined) init.body = JSON.stringify(body);
      let r;
      try {
        r = await doFetch(base + path, init);
      } catch (e) {
        throw new ApiError(0, 'dashboard server offline — run `druzhe ui`');
      }
      const text = await r.text();
      let json = null;
      try { json = text ? JSON.parse(text) : null; } catch (e) { /* non-JSON error page */ }
      if (!r.ok) throw new ApiError(r.status, (json && json.error) || text || `request failed (${r.status})`);
      return json;
    }

    async function blobUrl(path) {
      const r = await doFetch(base + path, { method: 'GET', headers: headers() });
      if (r.status === 404) return null;
      if (!r.ok) throw new ApiError(r.status, `request failed (${r.status})`);
      const blob = await r.blob();
      return URL.createObjectURL(blob);
    }

    // An SSE stream over fetch (EventSource can't send the Bearer header). Reconnects after a
    // drop; stops for good on 401/403 and reports it through onError.
    function stream(path, onEvent, onError) {
      let closed = false;
      let ctrl = null;
      let timer = null;
      const loop = async () => {
        while (!closed) {
          ctrl = typeof AbortController !== 'undefined' ? new AbortController() : null;
          try {
            const r = await doFetch(base + path, {
              method: 'GET',
              headers: headers({ accept: 'text/event-stream' }),
              signal: ctrl && ctrl.signal,
            });
            if (r.status === 401 || r.status === 403) {
              if (onError) onError(new ApiError(r.status, 'token rejected'));
              return;
            }
            if (!r.ok || !r.body) throw new ApiError(r.status, 'event stream failed');
            if (onError) onError(null);
            const parser = createSSEParser(onEvent);
            const reader = r.body.getReader();
            const dec = new TextDecoder();
            for (;;) {
              const { value, done } = await reader.read();
              if (done || closed) break;
              parser.feed(dec.decode(value, { stream: true }));
            }
          } catch (e) {
            if (closed) return;
            if (onError) onError(e instanceof ApiError ? e : new ApiError(0, 'event stream offline'));
          }
          if (closed) return;
          await new Promise((res) => { timer = setTimeout(res, retryMs); });
        }
      };
      loop();
      return {
        close() {
          closed = true;
          if (timer) clearTimeout(timer);
          if (ctrl) ctrl.abort();
        },
      };
    }

    const events = (onEvent, onError) => stream('/api/events', onEvent, onError);
    // Live JPEG frames ({ jpeg: base64, width, height, at }) of the attached tab. The server
    // runs the screencast only while a stream is open, so close() it when the view goes away.
    const screencast = (onFrame, onError) =>
      stream('/api/runs/current/screencast', (type, data) => { if (type === 'frame') onFrame(data); }, onError);

    return {
      request,
      events,
      screencast,
      status: () => request('GET', '/api/status'),
      runs: (limit) => request('GET', '/api/runs' + query({ limit })),
      currentRun: () => request('GET', '/api/runs/current').then((r) => r.run),
      run: (id) => request('GET', `/api/runs/${seg(id)}`),
      stopRun: (id) => request('POST', `/api/runs/${seg(id)}/stop`, {}),
      screenshotUrl: (id) => blobUrl(`/api/runs/${seg(id)}/screenshot`),
      recordingUrl: (id) => blobUrl(`/api/runs/${seg(id)}/recording`),
      confirmations: () => request('GET', '/api/confirmations'),
      // remember: 'allow' | 'ask' saves a per-site choice for this element (see view.rememberFor).
      decide: (id, decision, remember) => request('POST', `/api/confirmations/${seg(id)}`, remember ? { decision, remember } : { decision }),
      flows: () => request('GET', '/api/flows'),
      flow: (id) => request('GET', `/api/flows/${seg(id)}`),
      setVarDefaults: (id, defaults) => request('PUT', `/api/flows/${seg(id)}/vars`, { defaults }),
      deleteFlow: (id) => request('DELETE', `/api/flows/${seg(id)}`),
      exportFlow: (id) => request('GET', `/api/flows/${seg(id)}/export`),
      importFlow: (flow) => request('POST', '/api/flows/import', flow),
      runFlow: (id, vars) => request('POST', `/api/flows/${seg(id)}/run`, { vars }),
      // schedule: "hourly" | "daily HH:MM" | null (off); the daemon runs it with zero model calls.
      setSchedule: (id, schedule) => request('PUT', `/api/flows/${seg(id)}/schedule`, { schedule }),
      recaps: (limit) => request('GET', '/api/recaps' + query({ limit })),
      audit: (filter) => request('GET', '/api/audit' + query(filter)),
      overview: (period) => request('GET', '/api/overview' + query({ period })),
      settings: () => request('GET', '/api/settings'),
      // New Druzhe releases: status, "Check now", "Update" (progress comes as `update` events).
      updates: () => request('GET', '/api/updates'),
      checkUpdates: () => request('POST', '/api/updates/check', {}),
      installUpdate: () => request('POST', '/api/updates/install', {}),
      saveSettings: (s) => request('PUT', '/api/settings', s),
      // The profile: key names come with the settings; a value only when the user presses Show.
      profileShow: (key) => request('GET', `/api/profile/${seg(key)}`),
      profilePut: (key, value) => request('PUT', `/api/profile/${seg(key)}`, { value }),
      profileDelete: (key) => request('DELETE', `/api/profile/${seg(key)}`),
      learned: () => request('GET', '/api/learned'),
      forgetLearned: (key) => request('DELETE', `/api/learned/${seg(key)}`),
      attention: () => request('GET', '/api/attention'),
      // A notice's fix button: "Allow this site" (adds it to the allowlist) or "Done, continue".
      fixAttention: (id) => request('POST', `/api/attention/${seg(id)}/fix`, {}),
      // "Not now" on a notice: the waiting action fails as declined.
      declineAttention: (id) => request('POST', `/api/attention/${seg(id)}/decline`, {}),
      connection: () => request('GET', '/api/connection'),
      setConnectionMode: (mode) => request('PUT', '/api/connection', { mode }),
      attachTab: (id) => request('POST', `/api/connection/tabs/${seg(id)}/attach`, {}),
      // Settings › Tabs: take a tab back from Druzhe (an agent's own tab is closed).
      releaseTab: (id) => request('POST', `/api/connection/tabs/${seg(id)}/release`, {}),
      agents: () => request('GET', '/api/agents'),
      // hosts: agent ids; omitted connects every agent found on this machine.
      connectAgents: (hosts) => request('POST', '/api/agents/connect', hosts ? { hosts } : {}),
      disconnectAgents: (hosts) => request('POST', '/api/agents/disconnect', { hosts }),
    };
  }

  return { ApiError, readToken, query, createSSEParser, createClient, TOKEN_KEY };
});
