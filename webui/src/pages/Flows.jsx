/* Flows: saved replays. List, detail (steps, locators, postconditions, versions), var defaults,
   schedule, delete, export/import JSON, run with vars. */
(function () {
  const { Button, Badge, Card, Field, Input, Seg, Modal, Empty, Loading, ErrorLine, PageHead, useAsync, download } = window.BA.ui;
  const { fmtAgo, fmtClock, actionLabel, locatorLabel, postconditionLabel, placeholders, validSchedule, scheduleLabel } = window.BA.view;

  function RunModal({ api, detail, onClose, go, toast }) {
    const f = detail.flow;
    const [vars, setVars] = React.useState(() => Object.fromEntries(f.vars.map((k) => [k, detail.var_defaults[k] || ''])));
    const [busy, setBusy] = React.useState(false);
    const missing = f.vars.filter((k) => !vars[k]);
    const run = async () => {
      setBusy(true);
      try {
        const r = await api.runFlow(f.id, vars);
        toast(`started ${r.run_id} · replay, 0 LLM calls unless a step needs healing`);
        onClose();
        go('live');
      } catch (e) {
        toast(e.message, 'danger');
        setBusy(false);
      }
    };
    return (
      <Modal title={`Run ${f.name}`} onClose={onClose} footer={<React.Fragment>
        <Button variant="ghost" onClick={onClose}>Cancel</Button>
        <Button variant="primary" onClick={run} disabled={busy || missing.length > 0}>{busy ? 'Starting…' : '▶ Run flow'}</Button>
      </React.Fragment>}>
        <div className="ba-grid" style={{ gap: 12 }}>
          {f.vars.length === 0 && <div className="ba-hint">this flow takes no vars</div>}
          {f.vars.map((k) => (
            <Field key={k} label={`%${k}%`} error={!vars[k] ? 'required' : null}>
              <Input mono value={vars[k]} onChange={(e) => setVars({ ...vars, [k]: e.target.value })} />
            </Field>
          ))}
          <div className="ba-hint">irreversible steps still stop for your confirmation.</div>
        </div>
      </Modal>
    );
  }

  function VarsCard({ api, detail, onSaved, toast }) {
    const f = detail.flow;
    const [vals, setVals] = React.useState(detail.var_defaults);
    const [busy, setBusy] = React.useState(false);
    React.useEffect(() => setVals(detail.var_defaults), [detail.var_defaults]);
    const dirty = f.vars.some((k) => (vals[k] || '') !== (detail.var_defaults[k] || ''));
    const save = async () => {
      setBusy(true);
      try {
        const defaults = Object.fromEntries(f.vars.filter((k) => vals[k]).map((k) => [k, vals[k]]));
        onSaved(await api.setVarDefaults(f.id, defaults));
        toast('var defaults saved');
      } catch (e) { toast(e.message, 'danger'); }
      setBusy(false);
    };
    return (
      <Card title="Var defaults" meta={`${f.vars.length} vars`} actions={<Button size="sm" variant="primary" onClick={save} disabled={!dirty || busy}>{busy ? 'Saving…' : 'Save'}</Button>}>
        {f.vars.length === 0 ? <div className="ba-hint">no %vars% in this flow</div> : (
          <div className="ba-grid" style={{ gap: 10 }}>
            {f.vars.map((k) => (
              <Field key={k} label={`%${k}%`}>
                <Input mono value={vals[k] || ''} placeholder="no default" onChange={(e) => setVals({ ...vals, [k]: e.target.value })} />
              </Field>
            ))}
          </div>
        )}
      </Card>
    );
  }

  // Off, hourly or daily at a local time. The daemon replays it with zero model calls; an
  // irreversible step still waits for approval.
  function ScheduleCard({ api, detail, onSaved, toast }) {
    const saved = detail.schedule || null;
    const [kind, setKind] = React.useState(saved ? saved.split(' ')[0] : 'off');
    const [at, setAt] = React.useState(saved && saved.startsWith('daily ') ? saved.slice(6) : '09:00');
    const [busy, setBusy] = React.useState(false);
    React.useEffect(() => {
      setKind(saved ? saved.split(' ')[0] : 'off');
      if (saved && saved.startsWith('daily ')) setAt(saved.slice(6));
    }, [saved]);
    const next = kind === 'off' ? null : kind === 'hourly' ? 'hourly' : `daily ${at}`;
    const ok = validSchedule(next);
    const save = async () => {
      setBusy(true);
      try {
        const s = await api.setSchedule(detail.flow.id, next);
        onSaved((d) => ({ ...d, schedule: s.schedule }));
        toast(s.schedule ? `scheduled ${detail.flow.name} · ${scheduleLabel(s.schedule)}` : 'schedule off');
      } catch (e) { toast(e.message, 'danger'); }
      setBusy(false);
    };
    return (
      <Card title="Schedule" meta={scheduleLabel(saved)} actions={<Button size="sm" variant="primary" onClick={save} disabled={busy || !ok || next === saved}>{busy ? 'Saving…' : 'Save'}</Button>}>
        <div className="ba-grid" style={{ gap: 10 }}>
          <Seg value={kind} onChange={setKind} items={[{ value: 'off', label: 'Off' }, { value: 'hourly', label: 'Hourly' }, { value: 'daily', label: 'Daily' }]} />
          {kind === 'daily' && (
            <Field label="at (local time)" error={ok ? null : 'use HH:MM'}>
              <Input mono type="time" value={at} onChange={(e) => setAt(e.target.value)} />
            </Field>
          )}
          <div className="ba-hint">runs in the daemon with var defaults and zero model calls; irreversible steps still wait for you.</div>
        </div>
      </Card>
    );
  }

  function StepCard({ s, i }) {
    const ph = placeholders(s.action);
    return (
      <div style={{ padding: '12px 14px', borderTop: i ? '1px solid var(--border-faint)' : 0 }}>
        <div style={{ display: 'flex', gap: 10, alignItems: 'baseline', flexWrap: 'wrap' }}>
          <span className="mono" style={{ color: 'var(--text-lo)', width: 22 }}>{i + 1}</span>
          <span className="mono" style={{ color: 'var(--text-hi)', fontSize: 'var(--fs-sm)', flex: '1 1 260px', minWidth: 0, overflowWrap: 'anywhere' }}>{actionLabel(s.action)}</span>
          {s.irreversible && <Badge tone="warn">irreversible · confirms</Badge>}
          {ph.map((p) => <Badge key={p} tone="outline">{p}</Badge>)}
        </div>
        <div style={{ paddingLeft: 32, display: 'grid', gap: 3, marginTop: 6 }}>
          {s.note && <div className="ba-hint">{s.note}</div>}
          {(s.locators || []).length > 0 && (
            <div className="mono" style={{ fontSize: 'var(--fs-micro)', color: 'var(--text-mid)' }}>
              <span className="eyebrow" style={{ marginRight: 8 }}>locators</span>
              {s.locators.map((l, k) => <span key={k}>{k ? <span style={{ color: 'var(--text-faint)' }}> → </span> : null}{locatorLabel(l)}</span>)}
            </div>
          )}
          {s.postcondition && (
            <div className="mono" style={{ fontSize: 'var(--fs-micro)', color: 'var(--text-mid)' }}>
              <span className="eyebrow" style={{ marginRight: 8 }}>then</span>{postconditionLabel(s.postcondition)}
            </div>
          )}
        </div>
      </div>
    );
  }

  function FlowDetail({ api, id, back, go, toast }) {
    const d = useAsync(() => api.flow(id), [api, id]);
    const [running, setRunning] = React.useState(false);
    const [deleting, setDeleting] = React.useState(false);
    if (d.loading && !d.data) return <div className="ba-page"><Loading /></div>;
    if (!d.data) return <div className="ba-page"><ErrorLine error={d.error} onRetry={d.reload} /><Button onClick={back}>← Flows</Button></div>;
    const f = d.data.flow;
    const exp = async () => {
      try { download(`${f.name.replace(/\W+/g, '-')}.v${f.version}.json`, await api.exportFlow(f.id)); } catch (e) { toast(e.message, 'danger'); }
    };
    const del = async () => {
      try { await api.deleteFlow(f.id); toast(`deleted ${f.name}`); back(); } catch (e) { toast(e.message, 'danger'); }
    };
    return (
      <div className="ba-page">
        <Button variant="ghost" size="sm" onClick={back} style={{ marginBottom: 10 }}>← Flows</Button>
        <PageHead title={f.name} sub={<span className="mono">{f.id} · v{f.version} · updated {fmtAgo(f.updated_at)}</span>}>
          <Button onClick={exp}>Export JSON</Button>
          <Button variant="danger" onClick={() => setDeleting(true)}>Delete</Button>
          <Button variant="primary" onClick={() => setRunning(true)}>▶ Run</Button>
        </PageHead>
        <div style={{ display: 'flex', gap: 6, flexWrap: 'wrap', marginBottom: 16 }}>
          {f.url_patterns.map((p) => <Badge key={p} tone="outline">{p}</Badge>)}
        </div>
        <div className="ba-grid" style={{ gridTemplateColumns: 'repeat(auto-fit, minmax(min(100%, 300px), 1fr))', alignItems: 'start' }}>
          <Card title="Steps" meta={`${f.steps.length}`} pad={false} style={{ gridColumn: 'span 2', minWidth: 0 }}>
            {f.steps.map((s, i) => <StepCard key={i} s={s} i={i} />)}
          </Card>
          <div className="ba-grid">
            <ScheduleCard api={api} detail={d.data} onSaved={d.setData} toast={toast} />
            <VarsCard api={api} detail={d.data} onSaved={d.setData} toast={toast} />
            <Card title="Versions" pad={false}>
              {d.data.versions.map((v, i) => (
                <div key={v.version} style={{ display: 'flex', gap: 10, padding: '9px 14px', borderTop: i ? '1px solid var(--border-faint)' : 0, alignItems: 'baseline' }}>
                  <span className="mono" style={{ color: v.version === f.version ? 'var(--accent)' : 'var(--text-mid)', width: 28 }}>v{v.version}</span>
                  <span style={{ flex: 1, fontSize: 'var(--fs-sm)' }}>{v.change}</span>
                  <span className="mono" style={{ fontSize: 'var(--fs-micro)', color: 'var(--text-lo)' }}>{fmtClock(v.updated_at).slice(0, 10)}</span>
                </div>
              ))}
            </Card>
          </div>
        </div>
        {running && <RunModal api={api} detail={d.data} onClose={() => setRunning(false)} go={go} toast={toast} />}
        {deleting && (
          <Modal title="Delete flow" onClose={() => setDeleting(false)} footer={<React.Fragment>
            <Button variant="ghost" onClick={() => setDeleting(false)}>Cancel</Button>
            <Button variant="danger" onClick={del}>Delete {f.name}</Button>
          </React.Fragment>}>
            Deletes all {d.data.versions.length} versions of <span className="mono">{f.name}</span>. Export it first if you may want it back.
          </Modal>
        )}
      </div>
    );
  }

  function FlowList({ api, open, toast }) {
    const list = useAsync(() => api.flows(), [api]);
    const fileRef = React.useRef(null);
    const onFile = async (e) => {
      const file = e.target.files[0];
      e.target.value = '';
      if (!file) return;
      try {
        const s = await api.importFlow(JSON.parse(await file.text()));
        toast(`imported ${s.name} v${s.version}`);
        list.reload();
      } catch (err) {
        toast(err instanceof SyntaxError ? 'not valid JSON' : err.message, 'danger');
      }
    };
    return (
      <div className="ba-page">
        <PageHead title="Flows" sub="successful runs saved as steps; replays make no LLM calls">
          <input ref={fileRef} type="file" accept="application/json,.json" onChange={onFile} hidden />
          <Button onClick={() => fileRef.current.click()}>Import JSON</Button>
        </PageHead>
        <ErrorLine error={list.error} onRetry={list.reload} />
        <Card pad={false}>
          {list.loading && !list.data ? <Loading /> : list.data && list.data.length === 0 ? <Empty>no flows yet — finish a run and save it, or import a JSON export</Empty> : list.data && (
            <div className="ba-table-wrap"><table className="ba-table">
              <thead><tr><th>Name</th><th>URL patterns</th><th>Vars</th><th className="num">Steps</th><th className="num">Runs</th><th className="num">Last run</th><th>Schedule</th><th className="num">Version</th></tr></thead>
              <tbody>{list.data.map((f) => (
                <tr key={f.id} onClick={() => open(f.id)} style={{ cursor: 'pointer' }}>
                  <td><a href={`?page=flows&flow=${encodeURIComponent(f.id)}`} onClick={(e) => { e.preventDefault(); open(f.id); }} style={{ color: 'var(--text-hi)', textDecoration: 'none', fontWeight: 500 }}>{f.name}</a></td>
                  <td className="mono" style={{ fontSize: 'var(--fs-micro)', color: 'var(--text-mid)' }}>{f.url_patterns.join(' · ')}</td>
                  <td>{f.vars.length ? <span style={{ display: 'inline-flex', gap: 4, flexWrap: 'wrap' }}>{f.vars.map((v) => <Badge key={v} tone="outline">%{v}%</Badge>)}</span> : <span style={{ color: 'var(--text-faint)' }}>–</span>}</td>
                  <td className="num">{f.step_count}</td>
                  <td className="num">{f.runs}</td>
                  <td className="num" style={{ color: 'var(--text-lo)' }}>{fmtAgo(f.last_run_at)}</td>
                  <td>{f.schedule ? <Badge tone="accent">{scheduleLabel(f.schedule)}</Badge> : <span style={{ color: 'var(--text-faint)' }}>–</span>}</td>
                  <td className="num">v{f.version}</td>
                </tr>
              ))}</tbody>
            </table></div>
          )}
        </Card>
      </div>
    );
  }

  function Flows({ api, params, setParams, go, toast }) {
    return params.flow
      ? <FlowDetail api={api} id={params.flow} back={() => setParams({})} go={go} toast={toast} />
      : <FlowList api={api} open={(id) => setParams({ flow: id })} toast={toast} />;
  }

  window.BA.pages = Object.assign(window.BA.pages || {}, { Flows });
})();
