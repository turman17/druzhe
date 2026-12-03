/* Recaps: one card per finished task (host tasks, standalone runs, flow replays): what was done,
   steps, time, tokens and cost when known, the GIF if recorded, and the flow it was saved as. */
(function () {
  const { Button, Badge, Card, Empty, Loading, ErrorLine, PageHead, Stat, useAsync } = window.BA.ui;
  const { fmtAgo, fmtMs, fmtTokens, fmtUsd } = window.BA.view;

  function RecapCard({ r, go }) {
    const replay = r.tokens === 0;
    return (
      <Card className="ba-row-in">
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
      </Card>
    );
  }

  function Recaps({ api, live, go }) {
    const list = useAsync(() => api.recaps(), [api]);
    // Live recaps arrive by SSE; the fetched list fills in what happened before this tab opened.
    const seen = new Set((live.recaps || []).map((r) => r.task_id));
    const all = (live.recaps || []).concat((list.data || []).filter((r) => !seen.has(r.task_id)));
    return (
      <div className="ba-page">
        <PageHead title="Recaps" sub="what each finished task did, what it cost, and the flow it was saved as" />
        <ErrorLine error={list.error} onRetry={list.reload} />
        {list.loading && !list.data && !all.length ? <Card><Loading /></Card>
          : all.length === 0 ? <Card><Empty>no finished tasks yet — recaps show up here when a task ends</Empty></Card>
          : <div className="ba-grid">{all.map((r) => <RecapCard key={r.task_id} r={r} go={go} />)}</div>}
      </div>
    );
  }

  window.BA.pages = Object.assign(window.BA.pages || {}, { Recaps });
})();
