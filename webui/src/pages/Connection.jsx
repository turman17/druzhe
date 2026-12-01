/* Connection: how the daemon reaches Chrome (auto-connect or extension), status, tabs, pairing. */
(function () {
  const { Button, Badge, StatusBadge, Card, Field, Input, Seg, Empty, PageHead } = window.BA.ui;
  const { fmtAgo } = window.BA.view;

  function Pairing({ api, toast }) {
    const [code, setCode] = React.useState('');
    const [busy, setBusy] = React.useState(false);
    const [error, setError] = React.useState(null);
    const pair = async (e) => {
      e.preventDefault();
      setBusy(true);
      setError(null);
      try { await api.pair(code.trim().toUpperCase()); toast('extension paired'); setCode(''); } catch (err) { setError(err.message); }
      setBusy(false);
    };
    return (
      <form onSubmit={pair} style={{ display: 'flex', gap: 8, alignItems: 'flex-start', flexWrap: 'wrap' }}>
        <div style={{ flex: '0 1 220px' }}>
          <Field label="Pairing code" error={error} hint="shown in the extension popup">
            <Input mono value={code} onChange={(e) => setCode(e.target.value)} placeholder="ABCD-1234" autoComplete="off" maxLength={9} style={{ letterSpacing: '0.12em', textTransform: 'uppercase' }} />
          </Field>
        </div>
        <Button variant="primary" type="submit" disabled={busy || code.trim().length < 8} style={{ marginTop: 22 }}>{busy ? 'Pairing…' : 'Pair'}</Button>
      </form>
    );
  }

  function Connection({ api, live, toast }) {
    const c = live.connection;
    const [busy, setBusy] = React.useState(false);
    if (!c) return <div className="ba-page"><PageHead title="Connection" /><Empty>no connection info yet</Empty></div>;
    const setMode = async (mode) => {
      if (mode === c.mode) return;
      setBusy(true);
      try { await api.setConnectionMode(mode); } catch (e) { toast(e.message, 'danger'); }
      setBusy(false);
    };
    const forget = async () => {
      setBusy(true);
      try { await api.unpair(); toast('pairing forgotten'); } catch (e) { toast(e.message, 'danger'); }
      setBusy(false);
    };
    const attach = async (id) => {
      try { await api.attachTab(id); } catch (e) { toast(e.message, 'danger'); }
    };
    return (
      <div className="ba-page">
        <PageHead title="Connection" sub="your own Chrome, with your logins; the daemon keeps one connection open">
          <StatusBadge status={c.status} />
        </PageHead>
        <div className="ba-grid" style={{ gridTemplateColumns: 'repeat(auto-fit, minmax(min(100%, 380px), 1fr))', alignItems: 'start' }}>
          <Card title="Chrome mode" actions={<Seg value={c.mode} onChange={busy ? () => {} : setMode} items={[{ value: 'auto_connect', label: 'Auto-connect' }, { value: 'extension', label: 'Extension' }]} />}>
            {c.mode === 'auto_connect' ? (
              <div className="ba-grid" style={{ gap: 10 }}>
                <div style={{ fontSize: 'var(--fs-sm)', color: 'var(--text-mid)' }}>
                  Uses Chrome's remote-debugging toggle (<code>chrome://inspect/#remote-debugging</code>). Chrome asks you to Allow once per connection.
                </div>
                {c.chrome ? (
                  <div className="ba-well mono" style={{ padding: '8px 12px', fontSize: 'var(--fs-micro)', color: 'var(--text-mid)', overflowWrap: 'anywhere' }}>
                    {c.chrome.version}<br />{c.chrome.endpoint}
                  </div>
                ) : <div className="ba-hint" style={{ color: 'var(--warn)' }}>⚠ no DevToolsActivePort found — turn on the toggle and keep Chrome open</div>}
              </div>
            ) : (
              <div className="ba-grid" style={{ gap: 12 }}>
                <div style={{ fontSize: 'var(--fs-sm)', color: 'var(--text-mid)' }}>
                  Uses the sideloaded browser-agent extension. Chrome shows a debugging banner on attached tabs.
                </div>
                <div style={{ display: 'flex', gap: 8, alignItems: 'center', flexWrap: 'wrap' }}>
                  <Badge tone={c.extension && c.extension.paired ? 'ok' : 'warn'}>{c.extension && c.extension.paired ? 'paired' : 'not paired'}</Badge>
                  {c.extension && c.extension.version && <span className="mono" style={{ fontSize: 'var(--fs-micro)', color: 'var(--text-lo)' }}>v{c.extension.version} · seen {fmtAgo(c.extension.last_seen)}</span>}
                </div>
                {(c.pairing_required || !(c.extension && c.extension.paired)) && <Pairing api={api} toast={toast} />}
                {c.extension && c.extension.paired && (
                  <div style={{ display: 'flex', gap: 8, alignItems: 'center', flexWrap: 'wrap' }}>
                    <Button size="sm" onClick={forget} disabled={busy}>Forget pairing</Button>
                    <span className="ba-hint">after reinstalling the extension, so it can pair again</span>
                  </div>
                )}
              </div>
            )}
          </Card>
          <Card title="Tabs" meta={`${c.tabs.length}`} pad={false}>
            {c.tabs.length === 0 ? <Empty>no tabs visible{c.status !== 'connected' ? ' — not connected' : ''}</Empty> : c.tabs.map((t, i) => (
              <div key={t.id} style={{ display: 'flex', gap: 10, alignItems: 'center', padding: '9px 14px', borderTop: i ? '1px solid var(--border-faint)' : 0 }}>
                <div style={{ minWidth: 0, flex: 1 }}>
                  <div style={{ fontSize: 'var(--fs-sm)', whiteSpace: 'nowrap', overflow: 'hidden', textOverflow: 'ellipsis' }}>{t.title || 'untitled'}</div>
                  <div className="mono" style={{ fontSize: 'var(--fs-micro)', color: 'var(--text-lo)', whiteSpace: 'nowrap', overflow: 'hidden', textOverflow: 'ellipsis' }}>{t.url}</div>
                </div>
                {t.attached ? <Badge tone="accent">attached</Badge> : <Button size="sm" onClick={() => attach(t.id)} disabled={c.status !== 'connected'}>Attach</Button>}
              </div>
            ))}
          </Card>
        </div>
      </div>
    );
  }

  window.BA.pages = Object.assign(window.BA.pages || {}, { Connection });
})();
