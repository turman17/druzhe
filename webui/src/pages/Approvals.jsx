/* Approvals: the pending queue of irreversible actions (only a human click here resolves one), and the
   buttons the guard remembered per site. */
(function () {
  const { Button, Badge, Card, Empty, Loading, ErrorLine, PageHead, useAsync } = window.BA.ui;
  const { fmtAgo, actionLabel, rememberFor, siteOf, sendingTarget, learnedRow } = window.BA.view;

  function Row({ label, children }) {
    return (
      <div style={{ display: 'grid', gridTemplateColumns: '88px minmax(0, 1fr)', gap: 10, padding: '5px 0', alignItems: 'baseline' }}>
        <span className="eyebrow">{label}</span>
        <span style={{ minWidth: 0, overflowWrap: 'anywhere' }}>{children}</span>
      </div>
    );
  }

  // What the held click would send (core::Sending). Values come from the page: render as text only.
  function SendingPreview({ s }) {
    return (
      <div className="ba-well" style={{ marginTop: 10, padding: '10px 12px' }}>
        <div style={{ display: 'flex', gap: 8, alignItems: 'baseline', flexWrap: 'wrap', marginBottom: s.fields.length ? 6 : 0 }}>
          <span className="eyebrow">will send</span>
          <span className="mono" style={{ fontSize: 'var(--fs-sm)', color: 'var(--text-hi)', overflowWrap: 'anywhere' }}>{sendingTarget(s)}</span>
        </div>
        {s.fields.map((f, i) => (
          <div key={i} style={{ display: 'grid', gridTemplateColumns: 'minmax(80px, 160px) minmax(0, 1fr)', gap: 10, padding: '2px 0', fontSize: 'var(--fs-label)' }}>
            <span className="mono" style={{ color: 'var(--text-lo)', overflowWrap: 'anywhere' }}>{f.name}</span>
            <span className="mono" style={{ color: f.value === '(hidden)' ? 'var(--text-faint)' : 'var(--text-mid)', overflowWrap: 'anywhere' }}>{f.value}</span>
          </div>
        ))}
        {s.truncated && <div className="ba-hint" style={{ marginTop: 4 }}>more was sent than shown</div>}
      </div>
    );
  }

  function Item({ c, api, toast }) {
    const [busy, setBusy] = React.useState(null);
    const [choice, setChoice] = React.useState(null);
    const site = siteOf(c.origin);
    const decide = async (decision) => {
      setBusy(decision);
      try {
        await api.decide(c.id, decision, rememberFor(choice, decision));
        toast(decision === 'approve' ? `approved · ${c.summary}` : `denied · ${c.summary}`);
      } catch (e) {
        toast(e.message, 'danger');
        setBusy(null);
      }
    };
    return (
      <Card className="ba-row-in" style={{ borderLeft: '3px solid var(--warn)' }}>
        <div style={{ display: 'flex', gap: 12, alignItems: 'flex-start', flexWrap: 'wrap' }}>
          <div style={{ flex: '1 1 320px', minWidth: 0 }}>
            <div className="mono" style={{ fontSize: 15, color: 'var(--text-hi)', marginBottom: 8, overflowWrap: 'anywhere' }}>{c.summary}</div>
            <Row label="origin"><span className="mono">{c.origin}</span></Row>
            <Row label="reason">{c.reason}</Row>
            {c.learned && <Row label="learned">{c.learned}</Row>}
            <Row label="action"><span className="mono" style={{ fontSize: 'var(--fs-label)', color: 'var(--text-mid)' }}>{actionLabel(c.action)}</span></Row>
            <Row label="unresolved">
              {c.unresolved.length
                ? <span style={{ display: 'inline-flex', gap: 6, flexWrap: 'wrap' }}>{c.unresolved.map((p) => <Badge key={p} tone="warn">{p}</Badge>)}</span>
                : <span style={{ color: 'var(--text-lo)' }}>none</span>}
            </Row>
            <Row label="run"><span className="mono" style={{ color: 'var(--text-lo)' }}>{c.run_id} · asked {fmtAgo(c.created_at)}</span></Row>
            {c.sending && <SendingPreview s={c.sending} />}
          </div>
          <div style={{ display: 'flex', gap: 8, marginLeft: 'auto' }}>
            <Button variant="danger" onClick={() => decide('deny')} disabled={!!busy}>{busy === 'deny' ? 'Denying…' : '✕ Deny'}</Button>
            <Button variant="ok" onClick={() => decide('approve')} disabled={!!busy}>{busy === 'approve' ? 'Approving…' : '✓ Approve'}</Button>
          </div>
        </div>
        <div style={{ display: 'flex', gap: 16, flexWrap: 'wrap', marginTop: 8, fontSize: 'var(--fs-sm)', color: 'var(--text-mid)' }}>
          {[['allow', `Always allow on ${site}`], ['ask', `Always ask on ${site}`]].map(([k, label]) => (
            <label key={k} style={{ display: 'flex', gap: 6, alignItems: 'center' }}>
              <input type="checkbox" checked={choice === k} disabled={!!busy} onChange={(e) => setChoice(e.target.checked ? k : null)} />
              {label}
            </label>
          ))}
        </div>
        {c.unresolved.length > 0 && (
          <div className="ba-hint" style={{ marginTop: 8, color: 'var(--warn)' }}>⚠ some values are still placeholders; approving runs the action with them unresolved. Deny and fill the vault or flow vars if that is wrong.</div>
        )}
      </Card>
    );
  }

  // What each button did when clicked, and whether the user overrode it. Forget makes it unknown again.
  function Remembered({ api, toast }) {
    const res = useAsync(() => api.learned(), [api]);
    const [busy, setBusy] = React.useState(null);
    const forget = async (l) => {
      setBusy(l.key);
      try {
        await api.forgetLearned(l.key);
        res.setData(res.data.filter((x) => x.key !== l.key));
        toast(`forgot ${l.name}`);
      } catch (e) { toast(e.message, 'danger'); }
      setBusy(null);
    };
    return (
      <Card title="Remembered buttons" meta="learned from what each click sent; forget one to ask about it again" pad={false}>
        {!res.data
          ? <div style={{ padding: 12 }}><ErrorLine error={res.error} onRetry={res.reload} />{!res.error && <Loading />}</div>
          : res.data.length === 0
            ? <Empty>nothing remembered yet</Empty>
            : <div className="ba-table-wrap"><table className="ba-table">
              <thead><tr><th>Site</th><th>Button</th><th>What it did</th><th>Your choice</th><th></th></tr></thead>
              <tbody>{res.data.map((l) => {
                const r = learnedRow(l);
                return (
                  <tr key={l.key}>
                    <td className="mono">{r.site}</td>
                    <td className="mono">{r.button}</td>
                    <td>{r.did}</td>
                    <td>{r.choice}</td>
                    <td><Button size="sm" variant="ghost" onClick={() => forget(l)} disabled={busy === l.key} aria-label={`Forget ${l.name} on ${r.site}`}>Forget</Button></td>
                  </tr>
                );
              })}</tbody>
            </table></div>}
      </Card>
    );
  }

  function Approvals({ api, live, toast }) {
    const list = live.confirmations;
    return (
      <div className="ba-page">
        <PageHead title="Approvals" sub="submit, publish, pay, send and delete wait here for you. The model can't answer these.">
          <Badge tone={list.length ? 'warn' : 'outline'}>{list.length} pending</Badge>
        </PageHead>
        <div className="ba-grid">
          {list.length === 0
            ? <Card><Empty>nothing waiting — new requests show up here live</Empty></Card>
            : list.map((c) => <Item key={c.id} c={c} api={api} toast={toast} />)}
          <Remembered api={api} toast={toast} />
        </div>
      </div>
    );
  }

  window.BA.pages = Object.assign(window.BA.pages || {}, { Approvals });
})();
