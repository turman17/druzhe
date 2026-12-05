/* Live run: the current task, its steps (tier/model/tokens/$), latest snapshot text, the live
   screencast (screenshot or recording once it ends), stop. */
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
      <Card title="Last frame" meta={run.has_screenshot ? `after step ${lastStep}` : null} pad={false}>
        {err ? <ErrorLine error={err} /> : url
          ? <img src={url} alt="Latest page screenshot" style={{ display: 'block', width: '100%', borderRadius: '0 0 var(--r-md) var(--r-md)' }} />
          : <Empty>no screenshot — kept only while the live view was open</Empty>}
      </Card>
    );
  }

  // The tab as the agent sees it, overlay cursor included. The stream is open only while this is
  // mounted for an active run: the server screencasts only while someone watches.
  function LiveView({ api, run }) {
    const img = React.useRef(null);
    const [size, setSize] = React.useState(null);
    const [err, setErr] = React.useState(null);
    React.useEffect(() => {
      let shown = null;
      const s = api.screencast((f) => {
        if (img.current) img.current.src = 'data:image/jpeg;base64,' + f.jpeg;
        const next = `${f.width}×${f.height}`;
        if (next !== shown) { shown = next; setSize(next); }
      }, setErr);
      return () => s.close();
    }, [api, run.id]);
    return (
      <Card title="Live view" meta={size ? <span className="mono">{size}</span> : null} pad={false} style={{ gridColumn: '1 / -1' }}>
        {err && !size && <ErrorLine error={err} />}
        <img ref={img} alt="Live view of the attached tab"
          style={{ display: size ? 'block' : 'none', width: '100%', borderRadius: '0 0 var(--r-md) var(--r-md)' }} />
        {!size && !err && <Empty>waiting for the first frame — needs an attached Chrome tab</Empty>}
      </Card>
    );
  }

  // A finished run: its recording when one was made, else the last frame seen during it.
  function AfterRun({ api, run }) {
    const [gif, setGif] = React.useState(null);
    React.useEffect(() => {
      let alive = true;
      let made = null;
      api.recordingUrl(run.id).then((u) => { made = u; if (alive) setGif(u); }, () => {});
      return () => { alive = false; if (made && made.startsWith('blob:')) URL.revokeObjectURL(made); };
    }, [api, run.id]);
    if (!gif) return <Screenshot api={api} run={run} />;
    return (
      <Card title="Recording" pad={false}>
        <img src={gif} alt="Recording of the run" style={{ display: 'block', width: '100%', borderRadius: '0 0 var(--r-md) var(--r-md)' }} />
      </Card>
    );
  }

  function RecentRuns({ api, go }) {
    const runs = useAsync(() => api.runs(10), [api]);
    return (
      <Card title="Recent runs" pad={false}>
        <ErrorLine error={runs.error} onRetry={runs.reload} />
        {runs.data && !runs.data.length && <Empty>no runs yet — try <code>druzhe run "…"</code> or a flow</Empty>}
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

  // Notices the dashboard can fix with its one button (an upload folder only when one is offered);
  // the ones fixed in Chrome say so.
  const FIX_HERE = { allowlist: 'Allow this site', restricted_page: 'Done, continue', upload_folder: 'Allow this folder' };
  const IN_CHROME = ['file_access', 'tab_access'];

  // A human check (CAPTCHA) the agent cannot pass: the user solves it in the tab, the run goes on by itself.
  // A notice (a block only the user can fix) shows the daemon's fixed message and its fix.
  function AttentionBanner({ api, attention, toast }) {
    if (!attention) return null;
    const check = attention.kind === 'captcha' || attention.kind === 'check';
    const fix = attention.kind === 'upload_folder' && !attention.site ? null : FIX_HERE[attention.kind];
    const answer = (call) => async () => {
      try { await call(attention.id); } catch (e) { toast(e.message, 'danger'); }
    };
    return (
      <div className="ba-well" role="status" style={{ display: 'flex', alignItems: 'center', gap: 10, padding: '10px 14px', marginBottom: 16, borderColor: 'var(--border-accent)' }}>
        <span className="ba-dot" data-tone="warn" data-pulse="" />
        {check
          ? <span>Druzhe needs you: solve the check on <strong>{attention.site}</strong>. It continues by itself.</span>
          : <span>Druzhe needs you: {attention.message}{IN_CHROME.includes(attention.kind) ? ' Fix it in the Druzhe extension.' : ''}</span>}
        {check && <a className="ba-btn primary sm" href={`https://${attention.site}`} target="_blank" rel="noreferrer" style={{ marginLeft: 'auto' }}>Open {attention.site}</a>}
        {!check && <Button size="sm" variant="ghost" onClick={answer(api.declineAttention)} style={{ marginLeft: 'auto' }}>Not now</Button>}
        {fix && <Button size="sm" variant="primary" onClick={answer(api.fixAttention)}>{fix}</Button>}
      </div>
    );
  }

  // Every open check and notice, oldest first.
  function AttentionBanners({ api, attention, toast }) {
    return (attention || []).map((a) => <AttentionBanner key={a.id} api={api} attention={a} toast={toast} />);
  }

  function LiveRun({ api, live, go, toast }) {
    const run = live.run;
    const [stopping, setStopping] = React.useState(false);
    if (!run) {
      return (
        <div className="ba-page">
          <PageHead title="Live run" sub="nothing running" />
          <AttentionBanners api={api} attention={live.attention} toast={toast} />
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

        <AttentionBanners api={api} attention={live.attention} toast={toast} />
        {pending > 0 && (
          <div className="ba-well" style={{ display: 'flex', alignItems: 'center', gap: 10, padding: '10px 14px', marginBottom: 16, borderColor: 'var(--border-accent)' }}>
            <span className="ba-dot" data-tone="warn" data-pulse="" />
            <span>This run is paused on an irreversible action. It continues only after you decide.</span>
            <Button size="sm" variant="primary" onClick={() => go('approvals')} style={{ marginLeft: 'auto' }}>Review {pending} pending</Button>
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
          {active && <LiveView api={api} run={run} />}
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
          {!active && <AfterRun api={api} run={run} />}
        </div>
      </div>
    );
  }

  window.BA.pages = Object.assign(window.BA.pages || {}, { LiveRun });
})();
