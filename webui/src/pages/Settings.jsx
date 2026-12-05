/* Settings: providers (keys only as env: refs), tier -> model mapping incl. auto, allowlist defaults
   and the folders uploads may read from.
   The buttons the guard learned per site live on Approvals. */
(function () {
  const { Button, Card, Field, Input, Select, Dot, Loading, ErrorLine, PageHead, useAsync } = window.BA.ui;
  const { settingsErrors, uploadDirError } = window.BA.view;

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

  // guard.upload_dirs: the only folders `upload` may read files from. Saved with the other settings.
  function UploadFolders({ dirs, onChange }) {
    const [next, setNext] = React.useState('');
    const list = dirs || [];
    const error = next.trim() ? uploadDirError(next) || (list.includes(next.trim()) ? 'already listed' : null) : null;
    const add = () => { onChange(list.concat([next.trim()])); setNext(''); };
    return (
      <Card title="Upload folders" meta="uploads may only read files from these folders">
        {list.length === 0
          ? <div className="ba-hint">No folders yet: every upload asks you to allow its folder first.</div>
          : list.map((d) => (
            <div key={d} style={{ display: 'flex', gap: 8, alignItems: 'center', padding: '4px 0' }}>
              <span className="mono">{d}</span>
              <Button size="sm" variant="ghost" aria-label={`Remove ${d}`} style={{ marginLeft: 'auto' }} onClick={() => onChange(list.filter((x) => x !== d))}>✕</Button>
            </div>
          ))}
        <div style={{ display: 'flex', gap: 8, alignItems: 'start', marginTop: 8 }}>
          <Field error={error} hint="absolute or ~/ path to an existing folder; not your whole home folder">
            <Input mono value={next} placeholder="~/Documents/cv" aria-label="Upload folder" onChange={(e) => setNext(e.target.value)} />
          </Field>
          <Button size="sm" onClick={add} disabled={!next.trim() || !!error}>Add folder</Button>
        </div>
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

          <UploadFolders dirs={draft.upload_dirs} onChange={(upload_dirs) => setDraft({ ...draft, upload_dirs })} />

          <Card title="Token usage" meta="for the Overview page">
            <label style={{ display: 'flex', gap: 8, alignItems: 'center', fontSize: 'var(--fs-sm)' }}>
              <input type="checkbox" checked={draft.read_agent_logs !== false} onChange={(e) => setDraft({ ...draft, read_agent_logs: e.target.checked })} />
              Read token usage from my agents' logs (Claude Code, Codex). Only usage numbers and the first words of each request are read; nothing is stored. Off: tokens are estimated from what Druzhe sent.
            </label>
          </Card>

          <Card title="Approvals" meta="where Druzhe asks you">
            <label style={{ display: 'flex', gap: 8, alignItems: 'center', fontSize: 'var(--fs-sm)' }}>
              <input type="checkbox" checked={draft.native_dialog === true} onChange={(e) => setDraft({ ...draft, native_dialog: e.target.checked })} />
              Also ask in a system dialog. Off: approvals appear in the extension (side panel, popup and a Chrome notification) and on this dashboard; the system dialog only shows when neither is open.
            </label>
          </Card>

        </div>
      </div>
    );
  }

  window.BA.pages = Object.assign(window.BA.pages || {}, { Settings, UploadFolders });
})();
