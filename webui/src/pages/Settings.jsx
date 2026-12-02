/* Settings: providers (keys only as env: refs), tier -> model mapping incl. auto, allowlist defaults,
   and the buttons the guard has learned per site. */
(function () {
  const { Button, Card, Field, Input, Select, Dot, Empty, Loading, ErrorLine, PageHead, useAsync } = window.BA.ui;
  const { settingsErrors, learnedRow } = window.BA.view;

  const KINDS = ['anthropic', 'openai', 'openrouter', 'ollama', 'gemini'];
  const TIERS = [
    ['cheap', 'single actions, form fills'],
    ['top', 'planning, recovery'],
    ['vision', 'screenshots when the AX tree is not enough'],
  ];

  function TierRow({ tier, hint, value, providers, onChange, error }) {
    const auto = value === 'auto';
    const [pid, ...rest] = auto ? ['auto'] : String(value || '').split('/');
    const model = rest.join('/');
    return (
      <div style={{ display: 'grid', gridTemplateColumns: '110px 170px minmax(0, 1fr)', gap: 10, alignItems: 'start', padding: '8px 0' }}>
        <div><div className="mono" style={{ color: `var(--tier-${tier})` }}>{tier}</div><div className="ba-hint">{hint}</div></div>
        <Select value={pid} aria-label={`${tier} provider`}
          onChange={(e) => onChange(e.target.value === 'auto' ? 'auto' : `${e.target.value}/${model}`)}
          options={[{ value: 'auto', label: 'auto (router picks)' }].concat(providers.map((p) => ({ value: p.id, label: p.id })))} />
        <Field error={error}>
          <Input mono disabled={auto} value={auto ? '' : model} placeholder={auto ? 'chosen per step by the router' : 'model id'} aria-label={`${tier} model`}
            onChange={(e) => onChange(`${pid}/${e.target.value}`)} />
        </Field>
      </div>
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

  function Settings({ api, toast }) {
    const res = useAsync(() => api.settings(), [api]);
    const [draft, setDraft] = React.useState(null);
    const [busy, setBusy] = React.useState(false);
    React.useEffect(() => { if (res.data) setDraft(JSON.parse(JSON.stringify(res.data))); }, [res.data]);
    if (!draft) return <div className="ba-page"><PageHead title="Settings" /><ErrorLine error={res.error} onRetry={res.reload} />{!res.error && <Loading />}</div>;

    const errs = settingsErrors(draft);
    const dirty = JSON.stringify(draft) !== JSON.stringify(res.data);
    const setProvider = (i, patch) => setDraft({ ...draft, providers: draft.providers.map((p, k) => (k === i ? { ...p, ...patch } : p)) });
    const save = async () => {
      setBusy(true);
      const clean = { ...draft, allowlist: { ...draft.allowlist, default_origins: draft.allowlist.default_origins.filter(Boolean) } };
      try { res.setData(await api.saveSettings(clean)); toast('settings saved'); } catch (e) { toast(e.message, 'danger'); }
      setBusy(false);
    };

    return (
      <div className="ba-page">
        <PageHead title="Settings" sub="saved to the daemon config; applies to the next run">
          <Button variant="ghost" onClick={() => setDraft(JSON.parse(JSON.stringify(res.data)))} disabled={!dirty || busy}>Discard</Button>
          <Button variant="primary" onClick={save} disabled={!dirty || busy || Object.keys(errs).length > 0}>{busy ? 'Saving…' : 'Save settings'}</Button>
        </PageHead>
        <div className="ba-grid">
          <Card title="Providers" meta="keys are env: references; the key itself never touches this page"
            actions={<Button size="sm" onClick={() => setDraft({ ...draft, providers: draft.providers.concat([{ id: '', kind: 'openai', base_url: null, api_key: '', key_present: false }]) })}>+ Add provider</Button>}
            pad={false}>
            <div className="ba-table-wrap"><table className="ba-table">
              <thead><tr><th>Id</th><th>Kind</th><th>Base URL</th><th>API key</th><th></th></tr></thead>
              <tbody>{draft.providers.map((p, i) => (
                <tr key={i}>
                  <td style={{ minWidth: 130 }}><Field error={errs['provider:' + p.id]}><Input mono value={p.id} onChange={(e) => setProvider(i, { id: e.target.value.trim() })} aria-label="Provider id" /></Field></td>
                  <td style={{ minWidth: 130 }}><Select value={p.kind} options={KINDS} onChange={(e) => setProvider(i, { kind: e.target.value })} aria-label="Provider kind" /></td>
                  <td style={{ minWidth: 220 }}><Input mono value={p.base_url || ''} placeholder="default" onChange={(e) => setProvider(i, { base_url: e.target.value || null })} aria-label="Base URL" /></td>
                  <td style={{ minWidth: 240 }}>
                    <Field error={errs['key:' + p.id]} hint={p.api_key ? <span style={{ display: 'inline-flex', gap: 6, alignItems: 'center' }}><Dot tone={p.key_present ? 'ok' : 'warn'} />{p.key_present ? 'env var is set' : 'env var not set in the daemon'}</span> : 'no key (ollama, local)'}>
                      <Input mono value={p.api_key || ''} placeholder="env:ANTHROPIC_API_KEY" onChange={(e) => setProvider(i, { api_key: e.target.value || null })} aria-label="API key reference" />
                    </Field>
                  </td>
                  <td><Button size="sm" variant="ghost" aria-label={`Remove ${p.id}`} onClick={() => setDraft({ ...draft, providers: draft.providers.filter((_, k) => k !== i) })}>✕</Button></td>
                </tr>
              ))}</tbody>
            </table></div>
          </Card>

          <Card title="Tier mapping" meta="replay needs no model; escalation goes cheap → top → vision">
            {TIERS.map(([tier, hint]) => (
              <TierRow key={tier} tier={tier} hint={hint} value={draft.tiers[tier]} providers={draft.providers.filter((p) => p.id)}
                error={errs['tier:' + tier]} onChange={(v) => setDraft({ ...draft, tiers: { ...draft.tiers, [tier]: v } })} />
            ))}
          </Card>

          <Card title="Allowlist defaults" meta="each task starts with these origins">
            <div className="ba-grid" style={{ gap: 12 }}>
              <Field label="Default origins" hint="one per line; * matches a subdomain">
                <textarea className="ba-textarea" rows={5} value={draft.allowlist.default_origins.join('\n')}
                  onChange={(e) => setDraft({ ...draft, allowlist: { ...draft.allowlist, default_origins: e.target.value.split('\n').map((s) => s.trim()).filter((s, i, a) => s || i === a.length - 1) } })} />
              </Field>
              <label style={{ display: 'flex', gap: 8, alignItems: 'center', fontSize: 'var(--fs-sm)' }}>
                <input type="checkbox" checked={draft.allowlist.ask_on_new_origin} onChange={(e) => setDraft({ ...draft, allowlist: { ...draft.allowlist, ask_on_new_origin: e.target.checked } })} />
                Ask before visiting an origin outside the list (otherwise block it)
              </label>
            </div>
          </Card>

          <Remembered api={api} toast={toast} />
        </div>
      </div>
    );
  }

  window.BA.pages = Object.assign(window.BA.pages || {}, { Settings });
})();
