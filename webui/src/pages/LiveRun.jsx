/* Live run: the current task, its steps (tier/model/tokens/$), latest snapshot text, screenshot, stop. */
(function () {
  const { Button, Badge, StatusBadge, Tier, Card, Empty, ErrorLine, PageHead, Stat, Totals, useAsync } = window.BA.ui;
  const { fmtUsd, fmtTokens, fmtMs, fmtAgo, actionLabel, tone } = window.BA.view;

  function StepRow({ s }) {
    return (
      <tr className="ba-row-in">
        <td className="num" style={{ color: 'var(--text-lo)', width: 34 }}>{s.n}</td>
        <td><Tier tier={s.tier} /></td>
        <td>
          <div style={{ color: 'var(--text-hi)' }}>{s.summary}</div>
          <div className="mono" style={{ fontSize: 'var(--fs-micro)', color: 'var(--text-lo)', wordBreak: 'break-all' }}>{actionLabel(s.action)}</div>
          {s.error && <div className="mono" style={{ fontSize: 'var(--fs-micro)', color: 'var(--danger)' }}>{s.error}</div>}
        </td>
        <td className="mono" style={{ fontSize: 'var(--fs-micro)', color: 'var(--text-mid)', whiteSpace: 'nowrap' }}>{s.model || '–'}</td>
        <td className="num">{s.tier === 'replay' ? '–' : `${fmtTokens(s.input_tokens)} / ${fmtTokens(s.output_tokens)}`}</td>
        <td className="num">{s.tier === 'replay' ? '$0' : fmtUsd(s.cost_usd)}</td>
        <td className="num" style={{ color: 'var(--text-lo)' }}>{fmtMs(s.duration_ms)}</td>
        <td><Badge tone={tone(s.status)}>{s.status.replace('_', ' ')}</Badge></td>
      </tr>
    );
  }

  function Screenshot({ api, run }) {
    const [url, setUrl] = React.useState(null);
    const [err, setErr] = React.useState(null);
    const lastStep = run.steps.length;
    React.useEffect(() => {
      if (!run.has_screenshot) { setUrl(null); return undefined; }
      let alive = true;
      let made = null;
      api.screenshotUrl(run.id).then((u) => { made = u; if (alive) { setUrl(u); setErr(null); } }, (e) => alive && setErr(e));
      return () => { alive = false; if (made && made.startsWith('blob:')) URL.revokeObjectURL(made); };
    }, [api, run.id, run.has_screenshot, lastStep]);
    return (
      <Card title="Screenshot" meta={run.has_screenshot ? `after step ${lastStep}` : null} pad={false}>
        {err ? <ErrorLine error={err} /> : url
          ? <img src={url} alt="Latest page screenshot" style={{ display: 'block', width: '100%', borderRadius: '0 0 var(--r-md) var(--r-md)' }} />
          : <Empty>no screenshot — taken only when the vision tier runs</Empty>}
      </Card>
    );
  }

  function RecentRuns({ api, go }) {
    const runs = useAsync(() => api.runs(10), [api]);
    return (
      <Card title="Recent runs" pad={false}>
        <ErrorLine error={runs.error} onRetry={runs.reload} />
        {runs.data && !runs.data.length && <Empty>no runs yet — try <code>bagent run "…"</code> or a flow</Empty>}
        {runs.data && runs.data.length > 0 && (
          <div className="ba-table-wrap"><table className="ba-table">
            <thead><tr><th>Task</th><th>Mode</th><th>Status</th><th className="num">LLM calls</th><th className="num">$</th><th className="num">Started</th></tr></thead>
            <tbody>{runs.data.map((r) => (
              <tr key={r.id}>
                <td>{r.task}<div className="mono" style={{ fontSize: 'var(--fs-micro)', color: 'var(--text-lo)' }}>{r.id}</div></td>
                <td className="mono" style={{ fontSize: 'var(--fs-label)' }}>{r.mode}</td>
                <td><StatusBadge status={r.status} /></td>
                <td className="num">{r.totals.llm_calls}</td>
                <td className="num">{fmtUsd(r.totals.cost_usd)}</td>
                <td className="num" style={{ color: 'var(--text-lo)' }}>{fmtAgo(r.started_at)}</td>
              </tr>
            ))}</tbody>
          </table></div>
        )}
        <div style={{ padding: 10, borderTop: '1px solid var(--border-faint)' }}><Button size="sm" variant="ghost" onClick={() => go('flows')}>Run a saved flow →</Button></div>
      </Card>
    );
  }

  function LiveRun({ api, live, go, toast }) {
    const run = live.run;
    const [stopping, setStopping] = React.useState(false);
    if (!run) {
      return (
        <div className="ba-page">
          <PageHead title="Live run" sub="nothing running" />
          <RecentRuns api={api} go={go} />
        </div>
      );
    }
    const active = run.status === 'running' || run.status === 'waiting_confirm';
    const stop = async () => {
      setStopping(true);
      try { await api.stopRun(run.id); } catch (e) { toast(e.message, 'danger'); }
      setStopping(false);
    };
    const replaySteps = run.steps.filter((s) => s.tier === 'replay').length;
    const pending = live.confirmations.filter((c) => c.run_id === run.id).length;
    return (
      <div className="ba-page">
        <PageHead title="Live run" sub={<span className="mono">{run.id} · {run.mode}{run.flow_id ? ` · ${run.flow_id}` : ''} · started {fmtAgo(run.started_at)}</span>}>
          <StatusBadge status={run.status} />
          {active && <Button variant="danger" onClick={stop} disabled={stopping}>❚❚ {stopping ? 'Stopping…' : 'Stop run'}</Button>}
        </PageHead>

        {pending > 0 && (
          <div className="ba-well" style={{ display: 'flex', alignItems: 'center', gap: 10, padding: '10px 14px', marginBottom: 16, borderColor: 'var(--border-accent)' }}>
            <span className="ba-dot" data-tone="warn" data-pulse="" />
            <span>This run is paused on an irreversible action. It continues only after you decide.</span>
            <Button size="sm" variant="primary" onClick={() => go('confirm')} style={{ marginLeft: 'auto' }}>Review {pending} pending</Button>
          </div>
        )}

        <Card style={{ marginBottom: 16 }}>
          <div style={{ fontFamily: 'var(--font-display)', fontSize: 'var(--fs-h2)', fontWeight: 600, marginBottom: 12 }}>{run.task}</div>
          <div style={{ display: 'grid', gridTemplateColumns: 'repeat(auto-fit, minmax(130px, 1fr))', gap: 16 }}>
            <Stat label="steps" value={run.steps.length} sub={`${replaySteps} replayed`} />
            <Stat label="llm calls" value={run.totals.llm_calls} />
            <Stat label="tokens in / out" value={`${fmtTokens(run.totals.input_tokens)} / ${fmtTokens(run.totals.output_tokens)}`} />
            <Stat label="cost" value={fmtUsd(run.totals.cost_usd)} tone="accent" />
            <Stat label="origin" value={<span style={{ fontSize: 13 }}>{run.origin || '–'}</span>} />
          </div>
        </Card>

        <div className="ba-grid" style={{ gridTemplateColumns: 'repeat(auto-fit, minmax(min(100%, 420px), 1fr))', alignItems: 'start' }}>
          <Card title="Steps" meta={<Totals totals={run.totals} />} pad={false} style={{ gridColumn: '1 / -1' }}>
            <div className="ba-table-wrap"><table className="ba-table">
              <thead><tr><th className="num">#</th><th>Tier</th><th>Step</th><th>Model</th><th className="num">Tokens in/out</th><th className="num">$</th><th className="num">Time</th><th>Status</th></tr></thead>
              <tbody>{run.steps.map((s) => <StepRow key={s.n} s={s} />)}</tbody>
            </table></div>
            {!run.steps.length && <Empty>waiting for the first step…</Empty>}
          </Card>
          <Card title="Latest snapshot" meta={run.snapshot ? run.snapshot.title : null} pad={false}>
            {run.snapshot ? (
              <React.Fragment>
                <div className="mono" style={{ padding: '8px 12px', fontSize: 'var(--fs-micro)', color: 'var(--text-lo)', borderBottom: '1px solid var(--border-faint)', wordBreak: 'break-all' }}>{run.snapshot.url}</div>
                <pre className="ba-pre" style={{ maxHeight: 420 }}>{run.snapshot.text}</pre>
              </React.Fragment>
            ) : <Empty>no snapshot yet</Empty>}
          </Card>
          <Screenshot api={api} run={run} />
        </div>
      </div>
    );
  }

  window.BA.pages = Object.assign(window.BA.pages || {}, { LiveRun });
})();
