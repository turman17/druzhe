/* Usage: LLM calls, tokens, $ and replay share, per day and per task. */
(function () {
  const { Card, Seg, Empty, Loading, ErrorLine, PageHead, Stat, ShareBar, useAsync } = window.BA.ui;
  const { fmtUsd, fmtTokens, replayShare, usageTotals } = window.BA.view;

  const pct = (x) => (x == null ? '–' : `${Math.round(x * 100)}%`);

  function DayBars({ rows }) {
    const max = Math.max(...rows.map((r) => r.cost_usd), 0.0001);
    return (
      <div style={{ display: 'flex', alignItems: 'flex-end', gap: 4, height: 120, padding: '0 14px 10px' }}>
        {rows.map((r) => (
          <div key={r.key} title={`${r.label} · ${fmtUsd(r.cost_usd)} · ${r.llm_calls} calls · ${pct(replayShare(r))} replay`} style={{ flex: 1, display: 'flex', flexDirection: 'column', justifyContent: 'flex-end', height: '100%' }}>
            <div style={{ height: `${Math.max(2, (r.cost_usd / max) * 100)}%`, background: r.cost_usd ? 'var(--tier-top)' : 'var(--border-hairline)', borderRadius: '2px 2px 0 0', transformOrigin: 'bottom', animation: 'ba-meter-fill var(--dur-meter) var(--ease-out)' }} />
          </div>
        ))}
      </div>
    );
  }

  function UsageTable({ rows, first }) {
    return (
      <div className="ba-table-wrap"><table className="ba-table">
        <thead><tr><th>{first}</th><th className="num">Runs</th><th className="num">LLM calls</th><th className="num">Tokens in</th><th className="num">Tokens out</th><th className="num">$</th><th>Replay vs LLM steps</th></tr></thead>
        <tbody>{rows.map((r) => {
          const share = replayShare(r);
          return (
            <tr key={r.key}>
              <td style={{ minWidth: 180 }}>{first === 'Day' ? <span className="mono">{r.label}</span> : r.label}</td>
              <td className="num">{r.runs}</td>
              <td className="num">{r.llm_calls}</td>
              <td className="num">{fmtTokens(r.input_tokens)}</td>
              <td className="num">{fmtTokens(r.output_tokens)}</td>
              <td className="num">{fmtUsd(r.cost_usd)}</td>
              <td style={{ minWidth: 150 }}>
                <div style={{ display: 'flex', alignItems: 'center', gap: 8 }}>
                  <ShareBar share={share} width={90} />
                  <span className="mono" style={{ fontSize: 'var(--fs-micro)', color: 'var(--text-mid)' }}>{pct(share)} · {r.replay_steps}/{r.replay_steps + r.llm_steps}</span>
                </div>
              </td>
            </tr>
          );
        })}</tbody>
      </table></div>
    );
  }

  function Usage({ api }) {
    const [days, setDays] = React.useState(14);
    const res = useAsync(() => api.usage(days), [api, days]);
    const u = res.data;
    const t = u ? usageTotals(u.by_day) : null;
    return (
      <div className="ba-page">
        <PageHead title="Usage" sub="host-mode runs are paid by your subscription; $ counts standalone API calls only">
          <Seg value={days} onChange={setDays} items={[{ value: 7, label: '7d' }, { value: 14, label: '14d' }, { value: 30, label: '30d' }]} />
        </PageHead>
        <ErrorLine error={res.error} onRetry={res.reload} />
        {!u ? <Loading /> : (
          <div className="ba-grid">
            <Card>
              <div style={{ display: 'grid', gridTemplateColumns: 'repeat(auto-fit, minmax(140px, 1fr))', gap: 16 }}>
                <Stat label="runs" value={t.runs} />
                <Stat label="llm calls" value={t.llm_calls} />
                <Stat label="tokens in / out" value={`${fmtTokens(t.input_tokens)} / ${fmtTokens(t.output_tokens)}`} />
                <Stat label="spend" value={fmtUsd(t.cost_usd)} tone="accent" />
                <Stat label="replay share" value={pct(replayShare(t))} sub={`${t.replay_steps} replayed · ${t.llm_steps} llm steps`} tone="ok" />
              </div>
            </Card>
            <Card title="Per day" meta={`$ per day, last ${days}d`} pad={false}>
              {u.by_day.length === 0 ? <Empty>no usage yet</Empty> : (
                <React.Fragment>
                  <div style={{ paddingTop: 14 }}><DayBars rows={u.by_day} /></div>
                  <UsageTable rows={u.by_day.slice().reverse()} first="Day" />
                </React.Fragment>
              )}
            </Card>
            <Card title="Per task" pad={false}>
              {u.by_task.length === 0 ? <Empty>no runs in this window</Empty> : <UsageTable rows={u.by_task} first="Task" />}
            </Card>
          </div>
        )}
      </div>
    );
  }

  window.BA.pages = Object.assign(window.BA.pages || {}, { Usage });
})();
