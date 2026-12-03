/* Agents: the coding agents Druzhe is connected to (the Welcome page's card), and how the daemon
   reaches Chrome (auto-connect or extension): status, tabs, extension setup. */
(function () {
  const { Button, Badge, StatusBadge, Card, Field, Input, Seg, Empty, PageHead, useAgents, AgentsCard } = window.BA.ui;
  const { fmtAgo } = window.BA.view;

  function CopyCommand({ cmd, toast }) {
    const copy = async () => {
      try { await navigator.clipboard.writeText(cmd); toast('copied'); } catch (e) { toast('copy failed', 'danger'); }
    };
    return (
      <div style={{ display: 'flex', gap: 8, alignItems: 'center', flexWrap: 'wrap' }}>
        <code className="ba-well mono" style={{ padding: '6px 10px', fontSize: 'var(--fs-sm)' }}>{cmd}</code>
        <Button size="sm" onClick={copy}>Copy</Button>
      </div>
    );
  }

  function Extension({ ext, status, toast }) {
    if (status === 'connected') {
      return (
        <div style={{ display: 'flex', gap: 8, alignItems: 'center', flexWrap: 'wrap' }}>
          <Badge tone="ok">Connected</Badge>
          {ext && ext.version && <span className="mono" style={{ fontSize: 'var(--fs-micro)', color: 'var(--text-lo)' }}>v{ext.version} · seen {fmtAgo(ext.last_seen)}</span>}
        </div>
      );
    }
    if (status === 'not_set_up') {
      return (
        <div className="ba-grid" style={{ gap: 8 }}>
          <Badge tone="warn">Not set up</Badge>
          <CopyCommand cmd="druzhe connect" toast={toast} />
          <div className="ba-hint">then load the extension</div>
        </div>
      );
    }
    if (status === 'waiting') {
      return (
        <div className="ba-grid" style={{ gap: 8 }}>
          <Badge tone="warn">Waiting for the extension</Badge>
          <div className="ba-hint">open Chrome and click the Druzhe icon</div>
        </div>
      );
    }
    return <Badge tone="danger">Disconnected</Badge>;
  }

  function Agents({ api, live, toast }) {
    const c = live.connection;
    const [busy, setBusy] = React.useState(false);
    const agents = useAgents(api, toast, false);
    if (!c) return <div className="ba-page"><PageHead title="Agents" /><div className="ba-grid"><AgentsCard agents={agents} /><Card><Empty>no Chrome connection info yet</Empty></Card></div></div>;
    const setMode = async (mode) => {
      if (mode === c.mode) return;
      setBusy(true);
      try { await api.setConnectionMode(mode); } catch (e) { toast(e.message, 'danger'); }
      setBusy(false);
    };
    const attach = async (id) => {
      try { await api.attachTab(id); } catch (e) { toast(e.message, 'danger'); }
    };
    return (
      <div className="ba-page">
        <PageHead title="Agents" sub="the agents that use Druzhe, and your own Chrome with your logins">
          <span className="mono" style={{ fontSize: 'var(--fs-micro)', color: 'var(--text-lo)' }}>chrome</span><StatusBadge status={c.status} />
        </PageHead>
        <div className="ba-grid" style={{ gridTemplateColumns: 'repeat(auto-fit, minmax(min(100%, 380px), 1fr))', alignItems: 'start' }}>
          <AgentsCard agents={agents} />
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
                  Uses the Druzhe extension through native messaging. Chrome shows a debugging banner on attached tabs.
                </div>
                <Extension ext={c.extension} status={c.status} toast={toast} />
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

  window.BA.pages = Object.assign(window.BA.pages || {}, { Agents });
})();
