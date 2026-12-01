/* Audit log: append-only record of every action, confirmation and block. Filtered server-side. */
(function () {
  const { Badge, Card, Input, Select, Empty, Loading, ErrorLine, PageHead, Tier, useAsync } = window.BA.ui;
  const { fmtClock, tone } = window.BA.view;

  const KINDS = ['', 'action', 'navigate', 'confirm', 'blocked', 'flow', 'error'];
  const OUTCOMES = ['', 'ok', 'failed', 'approved', 'denied', 'blocked'];

  function useDebounced(v, ms) {
    const [d, setD] = React.useState(v);
    React.useEffect(() => { const t = setTimeout(() => setD(v), ms); return () => clearTimeout(t); }, [v, ms]);
    return d;
  }

  function Audit({ api }) {
    const [q, setQ] = React.useState('');
    const [kind, setKind] = React.useState('');
    const [outcome, setOutcome] = React.useState('');
    const dq = useDebounced(q, 250);
    const res = useAsync(() => api.audit({ q: dq, kind, outcome, limit: 200 }), [api, dq, kind, outcome]);
    const entries = res.data ? res.data.entries : [];
    return (
      <div className="ba-page">
        <PageHead title="Audit log" sub="append-only; every action the agent took or was stopped from taking" />
        <div style={{ display: 'flex', gap: 8, marginBottom: 12, flexWrap: 'wrap' }}>
          <Input placeholder="search summary, origin, run id" value={q} onChange={(e) => setQ(e.target.value)} style={{ flex: '1 1 260px', width: 'auto' }} aria-label="Search" />
          <Select value={kind} onChange={(e) => setKind(e.target.value)} options={KINDS.map((k) => ({ value: k, label: k || 'all kinds' }))} style={{ width: 150 }} aria-label="Kind" />
          <Select value={outcome} onChange={(e) => setOutcome(e.target.value)} options={OUTCOMES.map((k) => ({ value: k, label: k || 'all outcomes' }))} style={{ width: 150 }} aria-label="Outcome" />
        </div>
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
      </div>
    );
  }

  window.BA.pages = Object.assign(window.BA.pages || {}, { Audit });
})();
