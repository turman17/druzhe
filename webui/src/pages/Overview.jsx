/* Overview: the first page. What Druzhe did for you in a period: tasks, tokens and $, approvals,
   what replays saved, a per-day chart by agent, recent tasks, top sites and the agents. */
(function () {
  const { Button, Badge, Dot, Card, Seg, Empty, Loading, ErrorLine, PageHead, useAsync } = window.BA.ui;
  const {
    fmtUsd, fmtTokens, fmtMs, fmtAgo, PERIODS, agentColor, approx, fmtPct, fmtMinutes, fmtWhen,
    stackDays, overviewEmpty, outcomeShares, tone,
  } = window.BA.view;

  const EST_TIP = "includes estimates: where an agent's logs couldn't be read, this counts what Druzhe sent it (characters ÷ 4)";
  const SAVED_TIP = 'estimated: each replayed step priced at the average cost of a model step in this period';
  const OUTCOME_COLOR = { done: 'var(--ok)', failed: 'var(--danger)', stopped: 'var(--off)', running: 'var(--accent)' };

  // A figure that may be estimated: "≈" with an explanation on hover.
  function Fig({ estimated, tip, children }) {
    if (!estimated) return children;
    return <span className="ba-approx" title={tip || EST_TIP}><span className="ba-approx-mark">≈</span>{children}</span>;
  }

  function Swatch({ color, round }) {
    return <span aria-hidden="true" style={{ width: 9, height: 9, borderRadius: round ? '50%' : 2, background: color, flex: 'none', display: 'inline-block' }} />;
  }

  function Tile({ label, big, side, foot, children }) {
    return (
      <section className="ba-card ba-tile">
        <div className="eyebrow">{label}</div>
        <div style={{ display: 'flex', alignItems: 'baseline', gap: 10, flexWrap: 'wrap' }}>
          <div className="ba-bignum">{big}</div>
          {side}
        </div>
        {children}
        {foot && <div className="ba-tile-foot">{foot}</div>}
      </section>
    );
  }

  // Label left, value right: the small rows under a tile's number.
  function Line({ k, v, color, title }) {
    return (
      <div className="ba-kv" title={title}>
        <span style={{ display: 'inline-flex', alignItems: 'center', gap: 7, minWidth: 0 }}>{color && <Swatch color={color} round />}{k}</span>
        <span className="mono">{v}</span>
      </div>
    );
  }

  function TasksTile({ t }) {
    const shares = outcomeShares(t);
    const running = t.total - t.done - t.failed - t.stopped;
    return (
      <Tile label="Tasks" big={t.total} foot={running > 0 ? `${running} running now · success counts finished tasks` : 'success counts finished tasks'} side={t.done + t.failed + t.stopped > 0 && <span className="mono" style={{ color: 'var(--ok)', fontSize: 15 }}>{fmtPct(t.success_rate)} succeeded</span>}>
        <div className="ba-split" role="img" aria-label={shares.map((s) => `${s.n} ${s.outcome}`).join(', ')}>
          {shares.map((s) => <span key={s.outcome} style={{ flexGrow: s.share, background: OUTCOME_COLOR[s.outcome] }} />)}
        </div>
        <div className="ba-tile-rows">
          <Line k="done" v={t.done} color={OUTCOME_COLOR.done} />
          <Line k="failed" v={t.failed} color={OUTCOME_COLOR.failed} />
          <Line k="stopped" v={t.stopped} color={OUTCOME_COLOR.stopped} />
        </div>
      </Tile>
    );
  }

  function TokensTile({ t }) {
    const top = Math.max(...t.by_agent.map((a) => a.cost_usd), 0.0001);
    return (
      <Tile label="Spend" big={<Fig estimated={t.estimated}>{fmtUsd(t.cost_usd)}</Fig>}
        side={<span className="mono" style={{ color: 'var(--text-mid)', fontSize: 13 }}><Fig estimated={t.estimated}>{fmtTokens(t.input + t.output + t.cache_read + t.cache_write)}</Fig> tokens</span>}>
        <div className="ba-tile-rows">
          <Line k="in / out" v={`${fmtTokens(t.input)} / ${fmtTokens(t.output)}`} />
          <Line k="cache read / write" v={`${fmtTokens(t.cache_read)} / ${fmtTokens(t.cache_write)}`} />
        </div>
        {t.by_agent.length > 0 && (
          <div className="ba-tile-rows" style={{ borderTop: '1px solid var(--border-faint)', paddingTop: 10 }}>
            {t.by_agent.map((a) => (
              <div key={a.agent} className="ba-kv" title={`${a.agent}: ${fmtTokens(a.input)} in · ${fmtTokens(a.output)} out · ${fmtTokens(a.cache_read)} cache read · ${fmtTokens(a.cache_write)} cache write`}>
                <span style={{ display: 'inline-flex', alignItems: 'center', gap: 7, minWidth: 0, flex: 1 }}>
                  <Swatch color={agentColor(a.agent)} />
                  <span style={{ whiteSpace: 'nowrap', overflow: 'hidden', textOverflow: 'ellipsis' }}>{a.agent}</span>
                  <span className="ba-minibar"><span style={{ width: `${(a.cost_usd / top) * 100}%`, background: agentColor(a.agent) }} /></span>
                </span>
                <span className="mono">{fmtUsd(a.cost_usd)}</span>
              </div>
            ))}
          </div>
        )}
      </Tile>
    );
  }

  function ApprovalsTile({ a }) {
    return (
      <Tile label="Approvals" big={a.asked} foot="auto-allowed: remembered buttons that didn't need to ask"
        side={<span className="mono" style={{ color: 'var(--text-mid)', fontSize: 13 }}>asked you</span>}>
        <div className="ba-tile-rows">
          <Line k="✓ approved" v={a.approved} color="var(--ok)" />
          <Line k="✕ denied" v={a.denied} color="var(--danger)" />
          <Line k="auto-allowed" v={a.auto_allowed} color="var(--accent)" />
        </div>
        <div className="ba-tile-rows" style={{ borderTop: '1px solid var(--border-faint)', paddingTop: 10 }}>
          <Line k="median time to answer" v={fmtMs(a.median_answer_ms)} />
        </div>
      </Tile>
    );
  }

  function SavedTile({ s }) {
    return (
      <Tile label="Saved by replays" big={<Fig estimated tip={SAVED_TIP}>{fmtUsd(s.cost_saved_usd)}</Fig>} foot="≈ each replayed step priced at your average model step"
        side={<span className="mono" style={{ color: 'var(--text-mid)', fontSize: 13 }}>{s.flow_replays} replays</span>}>
        <div className="ba-tile-rows">
          <Line k="model calls skipped" v={s.model_calls_saved} color="var(--tier-replay)" />
          <Line k="flow replays" v={s.flow_replays} color="var(--tier-replay)" />
          <Line k="time in the browser" v={fmtMinutes(s.browser_minutes)} color="var(--text-lo)" title="minutes Druzhe worked in Chrome for you" />
        </div>
      </Tile>
    );
  }

  function AgentsStrip({ agents, go }) {
    return (
      <div className="ba-strip" aria-label="Agents">
        {agents.map((a) => (
          <button key={a.agent} type="button" className="ba-chip" onClick={() => go('agents')} title={a.connected ? `${a.agent} is connected` : `${a.agent} isn't connected: open Agents`}>
            <Dot tone={a.connected ? 'ok' : 'off'} />
            <span style={{ color: a.connected ? 'var(--text-hi)' : 'var(--text-lo)' }}>{a.agent}</span>
            <span className="mono" style={{ color: 'var(--text-lo)' }}>{a.last_used_ms ? fmtAgo(a.last_used_ms / 1000) : a.connected ? 'not used yet' : 'not connected'}</span>
          </button>
        ))}
      </div>
    );
  }

  const shortDay = (day) => new Date(day + 'T12:00:00').toLocaleDateString('en-US', { month: 'short', day: 'numeric' });

  function DayChart({ byDay }) {
    const [measure, setMeasure] = React.useState('tasks');
    const [hover, setHover] = React.useState(null);
    const { agents, cols, max, ticks } = stackDays(byDay, measure);
    const fmt = measure === 'tasks' ? (v) => String(Math.round(v * 10) / 10) : fmtUsd;
    const every = Math.max(1, Math.ceil(cols.length / 8));
    const h = hover == null ? null : cols[hover];
    return (
      <Card title={measure === 'tasks' ? 'Tasks per day' : 'Spend per day'} meta="stacked by agent"
        actions={<Seg value={measure} onChange={setMeasure} items={[{ value: 'tasks', label: 'Tasks' }, { value: 'cost_usd', label: '$' }]} />}>
        <div className="ba-legend">
          {agents.map((a) => <span key={a}><Swatch color={agentColor(a)} />{a}</span>)}
        </div>
        <div className="ba-chart" onMouseLeave={() => setHover(null)}>
          <div className="ba-chart-plot">
            {ticks.map((t) => (
              <div key={t} className="ba-chart-grid" style={{ bottom: `${(t / max) * 100}%` }}><span>{fmt(t)}</span></div>
            ))}
            <div className="ba-chart-cols">
              {cols.map((c, i) => (
                <div key={c.day} className="ba-chart-col" data-on={hover === i ? '' : undefined} onMouseEnter={() => setHover(i)}
                  aria-label={`${shortDay(c.day)}: ${fmt(c.total)}`}>
                  <div className="ba-chart-stack" style={{ height: `${(c.total / max) * 100}%` }}>
                    {c.segs.map((s) => <span key={s.agent} style={{ flexGrow: s.value, background: agentColor(s.agent) }} />)}
                  </div>
                </div>
              ))}
            </div>
            {h && (
              <div className="ba-chart-tip" style={{ left: `${((hover + 0.5) / cols.length) * 100}%`, transform: `translateX(${hover / cols.length > 0.7 ? '-100%' : hover / cols.length < 0.3 ? '0' : '-50%'})` }}>
                <div className="mono" style={{ color: 'var(--text-hi)', marginBottom: 4 }}>{shortDay(h.day)} · {fmt(h.total)}</div>
                {h.segs.length === 0 ? <div style={{ color: 'var(--text-lo)' }}>nothing</div> : h.segs.slice().reverse().map((s) => (
                  <div key={s.agent} className="ba-kv" style={{ gap: 14 }}><span style={{ display: 'inline-flex', gap: 6, alignItems: 'center' }}><Swatch color={agentColor(s.agent)} />{s.agent}</span><span className="mono">{fmt(s.value)}</span></div>
                ))}
              </div>
            )}
          </div>
          <div className="ba-chart-x">
            {cols.map((c, i) => <span key={c.day}>{(cols.length - 1 - i) % every === 0 ? shortDay(c.day) : ''}</span>)}
          </div>
        </div>
      </Card>
    );
  }

  function Sites({ sites }) {
    const top = Math.max(1, ...sites.map((s) => s.tasks));
    return (
      <Card title="Top sites" pad={false}>
        {sites.length === 0 ? <Empty>no sites yet</Empty> : (
          <table className="ba-table ba-sites">
            <thead><tr><th>Site</th><th className="num">Tasks</th><th className="num">Asked</th><th className="num">Denied</th></tr></thead>
            <tbody>{sites.map((s) => (
              <tr key={s.site}>
                <td style={{ minWidth: 0 }}>
                  <div className="mono" style={{ fontSize: 'var(--fs-label)', whiteSpace: 'nowrap', overflow: 'hidden', textOverflow: 'ellipsis', maxWidth: 190 }}>{s.site}</div>
                  <div className="ba-minibar" style={{ display: 'flex', maxWidth: 'none', height: 3, marginTop: 3 }}><span style={{ width: `${(s.tasks / top) * 100}%`, background: 'var(--accent)' }} /></div>
                </td>
                <td className="num">{s.tasks}</td>
                <td className="num" style={{ color: s.approvals ? 'var(--text-hi)' : 'var(--text-faint)' }}>{s.approvals}</td>
                <td className="num" style={{ color: s.denied ? 'var(--danger)' : 'var(--text-faint)' }}>{s.denied}</td>
              </tr>
            ))}</tbody>
          </table>
        )}
      </Card>
    );
  }

  function Approvals({ a }) {
    if (!a.approved && !a.denied) return <span style={{ color: 'var(--text-faint)' }}>–</span>;
    return (
      <span className="mono" style={{ display: 'inline-flex', gap: 8 }}>
        {a.approved > 0 && <span style={{ color: 'var(--ok)' }} title={`${a.approved} approved`}>✓{a.approved}</span>}
        {a.denied > 0 && <span style={{ color: 'var(--danger)' }} title={`${a.denied} denied`}>✕{a.denied}</span>}
      </span>
    );
  }

  function Outcome({ outcome }) {
    return <Badge tone={tone(outcome)}><Dot tone={tone(outcome)} pulse={outcome === 'running'} />{outcome}</Badge>;
  }

  function TasksTable({ tasks, go, nowMs }) {
    const [all, setAll] = React.useState(false);
    const rows = all ? tasks : tasks.slice(0, 10);
    return (
      <Card title="Recent tasks" meta={`${tasks.length} newest`} pad={false}
        actions={tasks.length > 10 && <Button size="sm" variant="ghost" onClick={() => setAll(!all)}>{all ? 'Show fewer' : `Show all ${tasks.length}`}</Button>}>
        <div className="ba-table-wrap"><table className="ba-table ba-tasks">
          <thead><tr>
            <th>When</th><th>Task</th><th>Agent</th><th className="num">Steps</th><th className="num">Tokens</th><th className="num">$</th>
            <th className="num">Time</th><th>Approvals</th><th>Outcome</th><th></th>
          </tr></thead>
          <tbody>{rows.map((t) => (
            <tr key={t.id}>
              <td className="mono" style={{ color: 'var(--text-lo)', whiteSpace: 'nowrap', fontSize: 'var(--fs-label)' }} title={new Date(t.started_ms).toLocaleString()}>{fmtWhen(t.started_ms, nowMs)}</td>
              <td style={{ minWidth: 240, maxWidth: 420 }}>
                <div style={{ overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap', color: t.title ? 'var(--text-hi)' : 'var(--text-lo)' }} title={t.title || undefined}>{t.title || 'task on ' + (t.sites[0] || 'a website')}</div>
                <div className="mono" style={{ fontSize: 'var(--fs-micro)', color: 'var(--text-lo)', overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap' }}>{t.sites.join(' · ')}</div>
              </td>
              <td style={{ whiteSpace: 'nowrap' }}><span style={{ display: 'inline-flex', alignItems: 'center', gap: 7 }}><Swatch color={agentColor(t.agent)} />{t.agent}</span></td>
              <td className="num">{t.steps}</td>
              <td className="num" title={`${t.tokens_in} in · ${t.tokens_out} out`}>{t.tokens_in + t.tokens_out ? <Fig estimated={t.estimated}>{fmtTokens(t.tokens_in + t.tokens_out)}</Fig> : <span style={{ color: 'var(--text-faint)' }}>0</span>}</td>
              <td className="num">{t.cost_usd ? <Fig estimated={t.estimated}>{fmtUsd(t.cost_usd)}</Fig> : <span style={{ color: 'var(--text-faint)' }}>$0</span>}</td>
              <td className="num" style={{ color: 'var(--text-mid)' }}>{fmtMs(t.duration_ms)}</td>
              <td><Approvals a={t.approvals} /></td>
              <td><Outcome outcome={t.outcome} /></td>
              <td style={{ whiteSpace: 'nowrap', textAlign: 'right' }}>
                {t.flow && <Button size="sm" variant="ghost" onClick={() => go('flows')} title={`saved as flow "${t.flow}"`}>↻ flow</Button>}
                {t.recap_id && <Button size="sm" variant="ghost" onClick={() => go('activity', { view: 'recaps', recap: t.recap_id })}>recap →</Button>}
              </td>
            </tr>
          ))}</tbody>
        </table></div>
      </Card>
    );
  }

  const EMPTY_SUB = { today: 'today', '7d': 'in the last 7 days', '30d': 'in the last 30 days', all: '' };

  function EmptyState({ period, agents, go, setPeriod }) {
    const connected = agents.some((a) => a.connected);
    const ever = agents.some((a) => a.last_used_ms);
    return (
      <Card>
        <div className="ba-hero-empty">
          <div className="ba-hero-glyph" aria-hidden="true">▶</div>
          <h2>{ever && period !== 'all' ? `No tasks ${EMPTY_SUB[period]}` : 'No tasks yet: ask your agent to do something on a website'}</h2>
          <p>
            {connected
              ? <span>Try “check which PRs are waiting for my review on GitHub” or “reply to my unread recruiter emails”. Tasks, tokens, $ and approvals show up here.</span>
              : <span>Connect Claude Code, Codex or Gemini CLI first; then ask it to do a task on a website.</span>}
          </p>
          <div style={{ display: 'flex', gap: 8, justifyContent: 'center' }}>
            {!connected && <Button variant="primary" onClick={() => go('agents')}>Connect your agents</Button>}
            {ever && period !== 'all' && <Button onClick={() => setPeriod('all')}>Show all time</Button>}
          </div>
        </div>
      </Card>
    );
  }

  function rangeLabel(o) {
    const f = (ms) => new Date(ms).toLocaleDateString('en-US', { month: 'short', day: 'numeric' });
    const a = f(o.from_ms);
    const b = f(o.to_ms);
    return a === b ? a : `${a} – ${b}`;
  }

  function Overview({ api, go, params, setParams }) {
    const period = PERIODS.some((p) => p.value === params.period) ? params.period : '7d';
    const res = useAsync(() => api.overview(period), [api, period]);
    const o = res.data;
    const setPeriod = (p) => setParams(p === '7d' ? {} : { period: p });
    const source = o && (o.usage_source === 'logs' ? "tokens from your agents' logs" : "tokens estimated: agents' logs not read");
    return (
      <div className="ba-page">
        <PageHead title="Overview" sub={o ? `${rangeLabel(o)} · ${source}` : 'what Druzhe did for you'}>
          <Seg value={period} onChange={setPeriod} items={PERIODS} />
        </PageHead>
        <ErrorLine error={res.error} onRetry={res.reload} />
        {!o ? (!res.error && <Card><Loading /></Card>) : (
          <div className="ba-grid">
            {o.agents.length > 0 && <AgentsStrip agents={o.agents} go={go} />}
            {overviewEmpty(o) ? <EmptyState period={period} agents={o.agents} go={go} setPeriod={setPeriod} /> : (
              <React.Fragment>
                <div className="ba-tiles">
                  <TasksTile t={o.tiles.tasks} />
                  <TokensTile t={o.tiles.tokens} />
                  <ApprovalsTile a={o.tiles.approvals} />
                  <SavedTile s={o.tiles.saved} />
                </div>
                <div className="ba-overview-mid">
                  <DayChart byDay={o.by_day} />
                  <Sites sites={o.sites} />
                </div>
                <TasksTable tasks={o.tasks} go={go} nowMs={o.to_ms} />
              </React.Fragment>
            )}
          </div>
        )}
      </div>
    );
  }

  window.BA.pages = Object.assign(window.BA.pages || {}, { Overview });
})();
