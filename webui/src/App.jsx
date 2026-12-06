/* Shell: nav + top bar, URL routing (?page= plus page params), theme, live state fed by /api/events, boot. */
(function () {
  const { Dot, Button } = window.BA.ui;
  const { applyEvent, tone } = window.BA.view;
  const P = window.BA.pages;

  const PAGES = [
    { id: 'overview', label: 'Overview', glyph: '◫', C: P.Overview },
    { id: 'live', label: 'Live run', glyph: '▶', C: P.LiveRun },
    { id: 'approvals', label: 'Approvals', glyph: '⚠', C: P.Approvals },
    { id: 'flows', label: 'Flows', glyph: '↻', C: P.Flows },
    { id: 'activity', label: 'Activity', glyph: '≡', C: P.Activity },
    { id: 'agents', label: 'Agents', glyph: '⇄', C: P.Agents },
    { id: 'settings', label: 'Settings', glyph: '⚙', C: P.Settings },
    // Not in the nav: the first run opens it (GET /api/agents `first_run`).
    { id: 'welcome', label: 'Welcome', glyph: '✦', C: P.Welcome, hidden: true },
  ];
  // Pages that were merged, so old links still land somewhere sensible.
  const MOVED = { confirm: ['approvals'], recaps: ['activity'], audit: ['activity', { view: 'audit' }], connection: ['agents'], usage: ['overview'] };
  const PARAMS = ['flow', 'period', 'view', 'recap', 'section'];

  function store(kind) {
    try { return window[kind]; } catch (e) { return null; }
  }

  function readTheme() {
    try { const t = localStorage.getItem('ba-theme'); if (t === 'light' || t === 'dark') return t; } catch (e) { /* blocked */ }
    return window.matchMedia && window.matchMedia('(prefers-color-scheme: light)').matches ? 'light' : 'dark';
  }

  function readRoute() {
    const q = new URLSearchParams(location.search);
    const params = {};
    for (const k of PARAMS) if (q.get(k)) params[k] = q.get(k);
    const moved = MOVED[q.get('page')];
    if (moved) return { page: moved[0], params: { ...moved[1], ...params } };
    const page = PAGES.some((p) => p.id === q.get('page')) ? q.get('page') : 'overview';
    return { page, params };
  }

  function writeRoute(page, params) {
    const q = new URLSearchParams(location.search);
    for (const k of ['page'].concat(PARAMS)) q.delete(k);
    if (page !== 'overview') q.set('page', page);
    for (const [k, v] of Object.entries(params || {})) q.set(k, v);
    const s = q.toString();
    history.pushState(null, '', location.pathname + (s ? '?' + s : ''));
  }

  function Banner({ link }) {
    const msg = {
      offline: <span>dashboard server offline — start it with <code>druzhe ui</code></span>,
      stale: <span>this tab's token was rejected — open the fresh URL printed by <code>druzhe ui</code></span>,
      notoken: <span>no token — open the URL printed by <code>druzhe ui</code>, or add <code>?mock=1</code> for a demo</span>,
    }[link];
    if (!msg) return null;
    return (
      <div className="ba-toast" data-tone="danger" role="status" style={{ display: 'flex', gap: 8, alignItems: 'center' }}>
        <Dot tone="danger" />{msg}
      </div>
    );
  }

  function App({ api, mock, hasToken }) {
    const [route, setRoute] = React.useState(readRoute);
    const [theme, setTheme] = React.useState(readTheme);
    const [live, setLive] = React.useState({ run: null, confirmations: [], connection: null, attention: [], recaps: [] });
    const [link, setLink] = React.useState(mock || hasToken ? 'ok' : 'notoken');
    const [toastMsg, setToastMsg] = React.useState(null);
    // The user's "Don't ask me" (settings approvals_mode), here or in the extension: read once,
    // then kept live by the `settings` event.
    const [approvalsOff, setApprovalsOff] = React.useState(false);
    React.useEffect(() => {
      api.settings().then((st) => setApprovalsOff(st && st.approvals_mode === 'off'), () => {});
    }, [api]);

    const toast = React.useCallback((text, t) => {
      setToastMsg({ text, tone: t, at: Date.now() });
    }, []);
    React.useEffect(() => {
      if (!toastMsg) return undefined;
      const id = setTimeout(() => setToastMsg(null), toastMsg.tone === 'danger' ? 6000 : 3200);
      return () => clearTimeout(id);
    }, [toastMsg]);

    React.useEffect(() => {
      document.documentElement.dataset.theme = theme;
      try { localStorage.setItem('ba-theme', theme); } catch (e) { /* blocked */ }
    }, [theme]);

    React.useEffect(() => {
      const onPop = () => setRoute(readRoute());
      window.addEventListener('popstate', onPop);
      return () => window.removeEventListener('popstate', onPop);
    }, []);

    const loadLive = React.useCallback(async () => {
      try {
        const [run, confirmations, connection, attention] = await Promise.all([api.currentRun(), api.confirmations(), api.connection(), api.attention()]);
        // An older daemon has no /api/updates: no banner, nothing else lost.
        const update = await api.updates().catch(() => null);
        setLive({ run, confirmations, connection, attention, update });
      } catch (e) {
        setLink(e.status === 401 || e.status === 403 ? 'stale' : 'offline');
      }
    }, [api]);

    React.useEffect(() => {
      if (link === 'notoken') return undefined;
      loadLive();
      const sub = api.events(
        (type, data) => {
          if (type === 'settings') setApprovalsOff(data && data.approvals_mode === 'off');
          setLive((s) => applyEvent(s, type, data));
        },
        (err) => {
          if (!err) { setLink((l) => { if (l === 'offline') loadLive(); return 'ok'; }); return; }
          setLink(err.status === 401 || err.status === 403 ? 'stale' : 'offline');
        },
      );
      return () => sub.close();
    }, [api, loadLive]);

    // The first run opens on Welcome, which connects the agents; an explicit ?page= wins.
    React.useEffect(() => {
      if (link === 'notoken' || new URLSearchParams(location.search).get('page')) return;
      api.agents().then((v) => { if (v.first_run) go('welcome'); }, () => {});
    }, [api]);

    // A run_status for a run we don't hold means a new run started: fetch it.
    React.useEffect(() => {
      if (!live.stale) return;
      api.currentRun().then((run) => setLive((s) => ({ ...s, run, stale: false })), () => setLive((s) => ({ ...s, stale: false })));
    }, [api, live.stale]);

    const go = (page, params) => {
      writeRoute(page, params);
      setRoute({ page, params: params || {} });
      window.scrollTo(0, 0);
    };
    const setParams = (params) => go(route.page, params);
    const current = PAGES.find((p) => p.id === route.page);
    const Page = current.C;
    const pending = live.confirmations.length;
    const run = live.run;
    const conn = live.connection;

    return (
      <div className="ba-shell">
        <nav className="ba-nav" aria-label="Pages">
          <div className="ba-brand" style={{ display: 'flex', alignItems: 'center', gap: 9, padding: '4px 10px 16px' }}>
            <svg width="22" height="22" viewBox="0 0 24 24" aria-hidden="true">
              <rect x="1.5" y="1.5" width="21" height="21" rx="4" fill="none" stroke="var(--accent)" strokeWidth="2" />
              <path d="M6 15.5l3.5-4 3 2.5 5.5-7" fill="none" stroke="var(--text-hi)" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" />
              <circle cx="18" cy="7" r="1.8" fill="var(--accent)" />
            </svg>
            <span style={{ fontFamily: 'var(--font-display)', fontWeight: 600, fontSize: 16, letterSpacing: '-0.02em' }}>Druzhe</span>
          </div>
          {PAGES.filter((p) => !p.hidden).map((p) => (
            <button key={p.id} type="button" className="ba-nav-item" aria-current={p.id === route.page ? 'page' : undefined} onClick={() => go(p.id)}>
              <span className="glyph" aria-hidden="true">{p.glyph}</span>{p.label}
              {p.id === 'approvals' && pending > 0 && <span className="count" style={{ color: 'var(--warn)' }}>{pending}</span>}
              {p.id === 'live' && run && (run.status === 'running' || run.status === 'waiting_confirm') && <span className="count"><Dot tone={tone(run.status)} pulse={run.status === 'running'} /></span>}
            </button>
          ))}
        </nav>
        <div className="ba-main">
          <header className="ba-topbar">
            <span className="mono" style={{ fontSize: 'var(--fs-micro)', color: 'var(--text-lo)', border: '1px solid var(--border-hairline)', borderRadius: 'var(--r-xs)', padding: '1px 6px' }}>{mock ? 'mock data' : location.host || 'file'}</span>
            {conn && (
              <button type="button" className="ba-btn ghost sm" onClick={() => go('agents')} title="Chrome connection">
                <Dot tone={tone(conn.status)} />chrome {conn.status}
              </button>
            )}
            {run && (
              <button type="button" className="ba-btn ghost sm" onClick={() => go('live')} style={{ minWidth: 0, maxWidth: 360 }} title={run.task}>
                <Dot tone={tone(run.status)} pulse={run.status === 'running'} />
                <span style={{ overflow: 'hidden', textOverflow: 'ellipsis' }}>{run.task}</span>
              </button>
            )}
            <span style={{ marginLeft: 'auto' }} />
            {pending > 0 && <Button size="sm" variant="primary" onClick={() => go('approvals')}>{pending} to approve</Button>}
            <Button size="sm" variant="ghost" onClick={() => setTheme(theme === 'dark' ? 'light' : 'dark')} aria-label="Toggle theme" title="Toggle light/dark">{theme === 'dark' ? '◐ light' : '◑ dark'}</Button>
          </header>
          {approvalsOff && (
            <div className="ba-banner" role="status" style={{ display: 'flex', gap: 8, alignItems: 'center', padding: '8px 16px', background: 'color-mix(in srgb, var(--amber-500) 16%, transparent)', color: 'var(--warn)', fontWeight: 600, fontSize: 'var(--fs-sm)' }}>
              <Dot tone="warn" />Approvals off: Druzhe sends without asking you.
              <button type="button" className="ba-btn ghost sm" style={{ marginLeft: 'auto' }} onClick={() => go('settings')}>Settings</button>
            </div>
          )}
          <UpdateBanner api={api} update={live.update} toast={toast} go={go} />
          <Page api={api} live={live} go={go} toast={toast} params={route.params} setParams={setParams} />
        </div>
        {link !== 'ok' ? <Banner link={link} /> : toastMsg && (
          <div className="ba-toast ba-row-in" data-tone={toastMsg.tone} role="status" key={toastMsg.at}>{toastMsg.text}</div>
        )}
      </div>
    );
  }

  // "Druzhe X is available": Update (the daemon installs it and restarts) and What's new.
  function UpdateBanner({ api, update, toast, go }) {
    const u = update;
    if (!u || (!u.available && !u.progress && !u.error)) return null;
    const install = async () => { try { await api.installUpdate(); } catch (e) { toast(e.message, 'danger'); } };
    return (
      <div className="ba-banner" role="status" style={{ display: 'flex', gap: 8, alignItems: 'center', flexWrap: 'wrap', padding: '8px 16px', background: 'color-mix(in srgb, var(--accent) 12%, transparent)', fontSize: 'var(--fs-sm)' }}>
        <Dot tone={u.error ? 'danger' : 'accent'} />
        <span style={{ fontWeight: 600 }}>{u.error || u.progress || `Druzhe ${u.latest} is available`}</span>
        {!u.error && !u.progress && <span style={{ color: 'var(--text-lo)' }}>you run {u.current}</span>}
        <span style={{ marginLeft: 'auto', display: 'flex', gap: 6 }}>
          {u.url && <a className="ba-btn ghost sm" href={u.url} target="_blank" rel="noopener">What's new ↗</a>}
          {u.available && !u.progress && <Button size="sm" variant="primary" onClick={install}>Update</Button>}
          <Button size="sm" variant="ghost" onClick={() => go('settings', { section: 'updates' })}>Settings</Button>
        </span>
      </div>
    );
  }

  function loadScript(src) {
    return new Promise((resolve, reject) => {
      const s = document.createElement('script');
      s.src = src;
      s.onload = resolve;
      s.onerror = () => reject(new Error('failed to load ' + src));
      document.head.appendChild(s);
    });
  }

  async function boot() {
    document.documentElement.dataset.theme = readTheme();
    const mock = new URLSearchParams(location.search).get('mock') === '1';
    let fetchImpl;
    if (mock) {
      await loadScript('mock-data.js');
      fetchImpl = window.BA.mock.createMockFetch(window.BA_MOCK_DATA);
    }
    const token = mock ? '' : window.BA.api.readToken(location, store('sessionStorage'), history);
    const api = window.BA.api.createClient({ token, fetch: fetchImpl });
    ReactDOM.createRoot(document.getElementById('root')).render(<App api={api} mock={mock} hasToken={!!token} />);
  }

  boot();
})();
