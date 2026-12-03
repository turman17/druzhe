/* Welcome: the first run. Connects every coding agent found (MCP server + Druzhe skill) by itself,
   then shows "Connected to your agents" and the extension. AgentsCard is reused by Connection. */
(function () {
  const { Button, Badge, Card, Empty, ErrorLine } = window.BA.ui;
  const { agentState, agentParts, welcomeState, agentErrors } = window.BA.view;

  // Agents state from /api/agents; with autoConnect, connects them once on the first run.
  function useAgents(api, toast, autoConnect) {
    const [view, setView] = React.useState(null);
    const [busy, setBusy] = React.useState(false);
    const [errors, setErrors] = React.useState({});
    const [error, setError] = React.useState(null);

    const change = React.useCallback(async (call) => {
      setBusy(true);
      try {
        const r = await call();
        setView(r);
        setErrors(agentErrors(r.results));
      } catch (e) {
        toast(e.message, 'danger');
      }
      setBusy(false);
    }, [toast]);

    const load = React.useCallback(async () => {
      setError(null);
      try {
        const v = await api.agents();
        setView(v);
        if (autoConnect && v.first_run) await change(() => api.connectAgents());
      } catch (e) {
        setError(e);
      }
    }, [api, autoConnect, change]);

    React.useEffect(() => { load(); }, [load]);

    return {
      view, busy, errors, error, reload: load,
      connect: (ids) => change(() => api.connectAgents(ids)),
      disconnect: (ids) => change(() => api.disconnectAgents(ids)),
    };
  }

  function Mark({ state }) {
    if (state === 'connected') {
      return (
        <svg className="ba-agent-mark" data-state={state} width="22" height="22" viewBox="0 0 22 22" aria-label="connected">
          <circle cx="11" cy="11" r="10" fill="var(--teal-dim)" stroke="var(--accent)" strokeWidth="1.5" />
          <path d="M6.5 11.5l3 3 6-6.5" fill="none" stroke="var(--accent)" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" />
        </svg>
      );
    }
    return (
      <svg className="ba-agent-mark" data-state={state} width="22" height="22" viewBox="0 0 22 22" aria-label={state.replace('_', ' ')}>
        <circle cx="11" cy="11" r="10" fill="none" stroke={state === 'not_found' ? 'var(--border-hairline)' : 'var(--warn)'} strokeWidth="1.5" strokeDasharray={state === 'not_found' ? '3 3' : undefined} />
      </svg>
    );
  }

  function AgentRow({ a, i, busy, error, onConnect, onDisconnect }) {
    const state = agentState(a);
    const dim = state === 'not_found';
    return (
      <div className="ba-agent-row" style={{ display: 'flex', gap: 12, alignItems: 'center', padding: '11px 16px', borderTop: i ? '1px solid var(--border-faint)' : 0 }}>
        <Mark state={state} />
        <div style={{ minWidth: 0, flex: 1 }}>
          <div style={{ fontSize: 'var(--fs-sm)', fontWeight: 600, color: dim ? 'var(--text-lo)' : 'var(--text-hi)' }}>{a.label}</div>
          <div style={{ fontSize: 'var(--fs-micro)', color: 'var(--text-lo)' }}>
            {state === 'connected' && <span className="mono" style={{ color: 'var(--accent)' }}>{agentParts(a)}</span>}
            {state === 'not_connected' && <span>not connected · gets {agentParts(a)}</span>}
            {state === 'not_found' && <span>not found — {a.hint}</span>}
          </div>
          {a.skill && a.skill.foreign && <div className="ba-hint" style={{ color: 'var(--warn)' }}>a <code>druzhe</code> skill Druzhe didn't write is in <code>{a.skill.path}</code>; left alone</div>}
          {a.old_mcp && <div className="ba-hint" style={{ color: 'var(--warn)' }}>still lists the old <code>bagent</code> server; Connect removes it</div>}
          {error && <div className="ba-hint" style={{ color: 'var(--danger)', overflowWrap: 'anywhere' }}>{error}</div>}
        </div>
        {state === 'connected' && <Button size="sm" variant="ghost" disabled={busy} onClick={() => onDisconnect([a.id])}>Disconnect</Button>}
        {state === 'not_connected' && <Button size="sm" variant="primary" disabled={busy} onClick={() => onConnect([a.id])}>Connect</Button>}
      </div>
    );
  }

  function AgentsCard({ agents }) {
    const { view, busy, errors, error, reload, connect, disconnect } = agents;
    const list = view ? view.agents : [];
    const waiting = list.filter((a) => agentState(a) === 'not_connected');
    return (
      <Card
        title="Agents"
        meta={view ? `${list.filter((a) => agentState(a) === 'connected').length} connected` : ''}
        pad={false}
        actions={waiting.length > 1 && <Button size="sm" disabled={busy} onClick={() => connect(waiting.map((a) => a.id))}>Connect all</Button>}
      >
        {error ? <div className="ba-card-body"><ErrorLine error={error} onRetry={reload} /></div>
          : !view ? <Empty>looking for agents…</Empty>
          : list.map((a, i) => <AgentRow key={a.id} a={a} i={i} busy={busy} error={errors[a.id]} onConnect={connect} onDisconnect={disconnect} />)}
      </Card>
    );
  }

  function ExtensionCard({ connection, storeUrl }) {
    const ext = (connection && connection.extension) || {};
    const linked = !!ext.connected;
    return (
      <Card title="Chrome extension" actions={<Badge tone={linked ? 'ok' : 'warn'}>{linked ? 'Linked' : 'Not linked'}</Badge>}>
        {linked ? (
          <div style={{ fontSize: 'var(--fs-sm)', color: 'var(--text-mid)' }}>
            Druzhe works in your own Chrome, with your logins{ext.version ? <span className="mono" style={{ color: 'var(--text-lo)' }}> · v{ext.version}</span> : null}.
          </div>
        ) : (
          <div className="ba-grid" style={{ gap: 10 }}>
            <div style={{ fontSize: 'var(--fs-sm)', color: 'var(--text-mid)' }}>Add the extension so your agents can work in your own Chrome, with your logins.</div>
            {storeUrl ? (
              <a className="ba-btn primary" href={storeUrl} target="_blank" rel="noreferrer" style={{ justifySelf: 'start' }}>Add to Chrome</a>
            ) : (
              <ol style={{ margin: 0, paddingLeft: 20, fontSize: 'var(--fs-sm)', color: 'var(--text-mid)', display: 'grid', gap: 4 }}>
                <li>Open <code>chrome://extensions</code> and turn on Developer mode.</li>
                <li>Click Load unpacked and pick the Druzhe extension folder (<code>extension/dist</code>).</li>
                <li>Click the Druzhe icon in Chrome; this card turns Linked.</li>
              </ol>
            )}
            {ext.host_installed === false && <div className="ba-hint" style={{ color: 'var(--warn)' }}>the native host isn't installed yet: run <code>druzhe connect</code></div>}
          </div>
        )}
      </Card>
    );
  }

  const HEAD = {
    connecting: ['Connecting your agents…', 'adding the Druzhe MCP server and skill to each agent on this machine'],
    connected: ['Connected to your agents', 'each one has the Druzhe MCP server and skill; ask it to do a task in a website'],
    partial: ['Connected to some of your agents', 'the rest need a look below'],
    not_connected: ["Your agents aren't connected yet", 'connect them below'],
    none_found: ['No coding agents found', 'install Claude Code, Codex, Gemini CLI or Antigravity, then connect it here'],
  };

  function Welcome({ api, live, go, toast }) {
    const agents = useAgents(api, toast, true);
    const state = agents.view ? welcomeState(agents.view.agents, agents.busy) : 'connecting';
    const [title, sub] = HEAD[state];
    return (
      <div className="ba-page">
        <header className="ba-welcome" data-state={state} style={{ display: 'grid', gap: 6, padding: '8px 0 20px' }}>
          <div className="mono" style={{ fontSize: 'var(--fs-micro)', color: 'var(--accent)', letterSpacing: '0.08em', textTransform: 'uppercase' }}>Welcome to Druzhe</div>
          <h1 style={{ margin: 0, fontFamily: 'var(--font-display)', fontSize: 30, fontWeight: 600, letterSpacing: '-0.02em', color: 'var(--text-hi)' }}>{title}</h1>
          <div style={{ fontSize: 'var(--fs-sm)', color: 'var(--text-mid)' }}>{sub}</div>
        </header>
        <div className="ba-grid" style={{ gridTemplateColumns: 'repeat(auto-fit, minmax(min(100%, 380px), 1fr))', alignItems: 'start' }}>
          <AgentsCard agents={agents} />
          <ExtensionCard connection={live.connection} storeUrl={agents.view && agents.view.extension.store_url} />
        </div>
        <div style={{ display: 'flex', gap: 8, marginTop: 20 }}>
          <Button variant="primary" disabled={state === 'connecting'} onClick={() => go('live')}>Open the dashboard</Button>
        </div>
      </div>
    );
  }

  window.BA.ui = Object.assign(window.BA.ui, { useAgents, AgentsCard, ExtensionCard });
  window.BA.pages = Object.assign(window.BA.pages || {}, { Welcome });
})();
