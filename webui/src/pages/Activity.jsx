/* Activity: what happened, two ways. Recaps: one card per finished task (host tasks, standalone runs,
   flow replays): what was done, steps, time, tokens and cost when known, the GIF if recorded, and the
   flow it was saved as. Audit log: append-only record of every action, confirmation and block,
   filtered server-side. One search box filters both. */
(function () {
  const { Button, Badge, Card, Input, Select, Seg, Empty, Loading, ErrorLine, PageHead, Stat, Tier, useAsync } = window.BA.ui;
  const { fmtAgo, fmtMs, fmtTokens, fmtUsd, fmtClock, tone } = window.BA.view;

  const KINDS = ['', 'action', 'navigate', 'confirm', 'blocked', 'flow', 'error'];
  const OUTCOMES = ['', 'ok', 'failed', 'approved', 'denied', 'unanswered', 'blocked'];

  function useDebounced(v, ms) {
    const [d, setD] = React.useState(v);
    React.useEffect(() => { const t = setTimeout(() => setD(v), ms); return () => clearTimeout(t); }, [v, ms]);
    return d;
  }

  function RecapCard({ r, go, focus }) {
    const replay = r.tokens === 0;
    const ref = React.useRef(null);
    React.useEffect(() => { if (focus && ref.current && ref.current.scrollIntoView) ref.current.scrollIntoView({ block: 'center' }); }, [focus]);
    return (
      <div ref={ref}><Card className="ba-row-in" style={focus ? { borderColor: 'var(--border-accent)', boxShadow: 'var(--glow-accent)' } : undefined}>
        <div style={{ display: 'flex', gap: 10, alignItems: 'baseline', flexWrap: 'wrap', marginBottom: 12 }}>
          <div style={{ fontFamily: 'var(--font-display)', fontSize: 'var(--fs-h3)', fontWeight: 600, flex: '1 1 320px', minWidth: 0, overflowWrap: 'anywhere' }}>{r.title}</div>
          <span className="mono" style={{ fontSize: 'var(--fs-micro)', color: 'var(--text-lo)' }}>{r.task_id} · {fmtAgo(r.ended_at)}</span>
        </div>
        <div style={{ display: 'grid', gridTemplateColumns: 'repeat(auto-fit, minmax(110px, 1fr))', gap: 16 }}>
          <Stat label="steps" value={r.steps} />
          <Stat label="time" value={fmtMs(r.wall_ms)} />
          <Stat label="tokens" value={r.tokens == null ? '–' : fmtTokens(r.tokens)} sub={r.tokens == null ? 'host subscription' : replay ? '0 model calls' : null} />
          <Stat label="cost" value={r.cost_usd == null ? '–' : fmtUsd(r.cost_usd)} tone={r.cost_usd ? 'accent' : null} />
        </div>
        {(r.flow || r.gif) && (
          <div style={{ display: 'flex', gap: 8, alignItems: 'center', flexWrap: 'wrap', marginTop: 12 }}>
            {r.flow && <Badge tone="ok">saved as flow</Badge>}
            {r.flow && <Button size="sm" variant="ghost" onClick={() => go('flows')}>{r.flow} →</Button>}
            {r.gif && <span className="mono" title="GIF of the run" style={{ fontSize: 'var(--fs-micro)', color: 'var(--text-mid)', overflowWrap: 'anywhere' }}>GIF · {r.gif}</span>}
          </div>
        )}
      </Card></div>
    );
  }

  const recapMatches = (r, q) => !q || [r.title, r.task_id, r.flow].some((s) => s && String(s).toLowerCase().includes(q.toLowerCase()));

  function Recaps({ api, live, go, q, focus }) {
    const list = useAsync(() => api.recaps(50), [api]);
    // Live recaps arrive by SSE; the fetched list fills in what happened before this tab opened.
    const seen = new Set((live.recaps || []).map((r) => r.task_id));
    const all = (live.recaps || []).concat(((list.data && list.data.recaps) || []).filter((r) => !seen.has(r.task_id))).filter((r) => recapMatches(r, q));
    return (
      <React.Fragment>
        <ErrorLine error={list.error} onRetry={list.reload} />
        {list.loading && !list.data && !all.length ? <Card><Loading /></Card>
          : all.length === 0 ? <Card><Empty>{q ? 'no recaps match' : 'no finished tasks yet — recaps show up here when a task ends'}</Empty></Card>
          : <div className="ba-grid">{all.map((r) => <RecapCard key={r.task_id} r={r} go={go} focus={r.task_id === focus} />)}</div>}
      </React.Fragment>
    );
  }

  function Audit({ api, q, kind, outcome }) {
    const res = useAsync(() => api.audit({ q, kind, outcome, limit: 200 }), [api, q, kind, outcome]);
    const entries = res.data ? res.data.entries : [];
    return (
      <React.Fragment>
        <ErrorLine error={res.error} onRetry={res.reload} />
        <Card pad={false} title="Entries" meta={res.data ? `${entries.length} of ${res.data.total}` : null}>
          {res.loading && !res.data ? <Loading /> : entries.length === 0 ? <Empty>no entries match</Empty> : (
            <div className="ba-table-wrap"><table className="ba-table">
              <thead><tr><th>Time</th><th>Run</th><th>Kind</th><th>Origin</th><th>Summary</th><th>Tier</th><th>Outcome</th></tr></thead>
              <tbody>{entries.map((e) => (
                <tr key={e.id}>
                  <td className="mono" style={{ fontSize: 'var(--fs-micro)', color: 'var(--text-lo)', whiteSpace: 'nowrap' }}>{fmtClock(e.at)}</td>
                  <td className="mono" style={{ fontSize: 'var(--fs-micro)' }}>{e.run_id}</td>
                  <td className="mono" style={{ fontSize: 'var(--fs-label)' }}>{e.kind}</td>
                  <td className="mono" style={{ fontSize: 'var(--fs-micro)', color: 'var(--text-mid)' }}>{e.origin}</td>
                  <td style={{ minWidth: 220 }}>{e.summary}</td>
                  <td>{e.tier ? <Tier tier={e.tier} /> : <span style={{ color: 'var(--text-faint)' }}>–</span>}</td>
                  <td><Badge tone={tone(e.outcome)}>{e.outcome}</Badge></td>
                </tr>
              ))}</tbody>
            </table></div>
          )}
        </Card>
      </React.Fragment>
    );
  }

  function Activity({ api, live, go, params, setParams }) {
    const view = params.view === 'audit' ? 'audit' : 'recaps';
    const [q, setQ] = React.useState('');
    const [kind, setKind] = React.useState('');
    const [outcome, setOutcome] = React.useState('');
    const dq = useDebounced(q, 250);
    return (
      <div className="ba-page">
        <PageHead title="Activity" sub={view === 'recaps' ? 'what each finished task did, what it cost, and the flow it was saved as' : 'append-only; every action the agent took or was stopped from taking'}>
          <Seg value={view} onChange={(v) => setParams(v === 'audit' ? { view: v } : {})} items={[{ value: 'recaps', label: 'Recaps' }, { value: 'audit', label: 'Audit log' }]} />
        </PageHead>
        <div style={{ display: 'flex', gap: 8, marginBottom: 12, flexWrap: 'wrap' }}>
          <Input placeholder={view === 'recaps' ? 'filter by task, flow or id' : 'search summary, origin, run id'} value={q} onChange={(e) => setQ(e.target.value)} style={{ flex: '1 1 260px', width: 'auto' }} aria-label="Filter" />
          {view === 'audit' && <Select value={kind} onChange={(e) => setKind(e.target.value)} options={KINDS.map((k) => ({ value: k, label: k || 'all kinds' }))} style={{ width: 150 }} aria-label="Kind" />}
          {view === 'audit' && <Select value={outcome} onChange={(e) => setOutcome(e.target.value)} options={OUTCOMES.map((k) => ({ value: k, label: k || 'all outcomes' }))} style={{ width: 150 }} aria-label="Outcome" />}
        </div>
        {view === 'recaps'
          ? <Recaps api={api} live={live} go={go} q={dq} focus={params.recap} />
          : <Audit api={api} q={dq} kind={kind} outcome={outcome} />}
      </div>
    );
  }

  window.BA.pages = Object.assign(window.BA.pages || {}, { Activity });
})();
