/* Settings: providers (keys only as env: refs), tier -> model mapping incl. auto, allowlist defaults,
   the folders uploads may read from, and the permissions the extension's options page edits too:
   approvals (trusted sites, "Don't ask me"), agent access and the profile values agents fill.
   The buttons the guard learned per site live on Approvals. */
(function () {
  const { Button, Card, Field, Input, Select, Dot, Loading, ErrorLine, PageHead, useAsync } = window.BA.ui;
  const { settingsErrors, settingsPatch, uploadDirError } = window.BA.view;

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

  const OFF_WARNING = 'Druzhe will send payments, posts and forms without asking you. Anything it does is still logged.';
  const ACCESS = [{ value: 'act', label: 'Can act' }, { value: 'read', label: 'Read only' }, { value: 'off', label: 'Off' }];

  // approvals.mode and approvals.trusted_sites; turning approvals off takes a second, explicit click.
  function ApprovalsCard({ draft, setDraft }) {
    const [confirming, setConfirming] = React.useState(false);
    const [next, setNext] = React.useState('');
    const off = draft.approvals_mode === 'off';
    const sites = draft.trusted_sites || [];
    const add = () => { if (next.trim() && !sites.includes(next.trim())) setDraft({ ...draft, trusted_sites: sites.concat([next.trim()]) }); setNext(''); };
    return (
      <Card title="Approvals" meta="when and where Druzhe asks you">
        <div className="ba-grid" style={{ gap: 12 }}>
          <div style={{ fontSize: 'var(--fs-sm)' }}>{off ? 'Approvals are off: Druzhe sends without asking. Everything is still logged.' : 'Druzhe asks you before anything that sends data: forms, posts, payments.'}</div>
          <Field label="Trusted sites" hint="Druzhe doesn't ask before sending from these sites to these sites; anything going elsewhere, or from another site's frame, is still asked. Still logged. Without http:// a site is trusted over https only.">
            <div>
              {sites.length === 0 ? <div className="ba-hint">None: Druzhe asks on every site.</div> : sites.map((d) => (
                <div key={d} style={{ display: 'flex', gap: 8, alignItems: 'center', padding: '4px 0' }}>
                  <span className="mono">{d}</span>
                  <Button size="sm" variant="ghost" aria-label={`Remove ${d}`} style={{ marginLeft: 'auto' }} onClick={() => setDraft({ ...draft, trusted_sites: sites.filter((x) => x !== d) })}>✕</Button>
                </div>
              ))}
              <div style={{ display: 'flex', gap: 8, marginTop: 8 }}>
                <Input mono value={next} placeholder="shop.example.com" aria-label="Trusted site" onChange={(e) => setNext(e.target.value)} />
                <Button size="sm" onClick={add} disabled={!next.trim()}>Add site</Button>
              </div>
            </div>
          </Field>
          <label style={{ display: 'flex', gap: 8, alignItems: 'center', fontSize: 'var(--fs-sm)' }}>
            <input type="checkbox" aria-label="Don't ask me (all sites)" checked={off || confirming}
              onChange={(e) => (e.target.checked ? setConfirming(true) : (setConfirming(false), setDraft({ ...draft, approvals_mode: 'ask' })))} />
            Don't ask me (all sites). Off by default. CAPTCHAs still come to you; agents still never see your profile values.
          </label>
          {confirming && !off && (
            <div role="alertdialog" aria-label="Turn approvals off?" style={{ display: 'grid', gap: 8, padding: 12, border: '1px solid var(--warn)', borderRadius: 'var(--r-sm)' }}>
              <div style={{ fontWeight: 600 }}>{OFF_WARNING}</div>
              <div style={{ display: 'flex', gap: 8 }}>
                <Button size="sm" onClick={() => setConfirming(false)}>Keep asking</Button>
                <Button size="sm" variant="danger" onClick={() => { setConfirming(false); setDraft({ ...draft, approvals_mode: 'off' }); }}>Turn approvals off</Button>
              </div>
            </div>
          )}
          <label style={{ display: 'flex', gap: 8, alignItems: 'center', fontSize: 'var(--fs-sm)' }}>
            <input type="checkbox" checked={draft.native_dialog === true} onChange={(e) => setDraft({ ...draft, native_dialog: e.target.checked })} />
            Also ask in a system dialog. Off: approvals appear in the extension (side panel, popup and a Chrome notification) and on this dashboard; the system dialog only shows when neither is open.
          </label>
        </div>
      </Card>
    );
  }

  // [agents.<id>] access: Can act, Read only (look, read, navigate) or Off (every tool refused).
  function AgentAccess({ agents, onChange }) {
    return (
      <Card title="Agents" meta="what each agent may do through Druzhe">
        {(agents || []).map((a) => (
          <div key={a.id} style={{ display: 'flex', gap: 8, alignItems: 'center', padding: '4px 0' }}>
            <span style={{ flex: 1 }}>{a.label}</span>
            <Select value={a.access} options={ACCESS} aria-label={`${a.label} access`}
              onChange={(e) => onChange(agents.map((x) => (x.id === a.id ? { ...x, access: e.target.value } : x)))} />
          </div>
        ))}
        <div className="ba-hint">Read only: looks, reads and navigates; never clicks, types, uploads or runs flows. Off: every tool is refused, and the agent is told why.</div>
        <div className="ba-hint" style={{ color: 'var(--warn)' }}>A convenience, not a lock: agents are told apart by the name they report, and an agent that can run commands on this computer can still use the druzhe command line.</div>
      </Card>
    );
  }

  // The profile (vault). Saved at once, not with the draft; a value is fetched only on Show.
  function YourData({ api, keys, onKeys, toast }) {
    const [shown, setShown] = React.useState({});
    const [key, setKey] = React.useState('');
    const [value, setValue] = React.useState('');
    const act = async (work) => { try { onKeys((await work()).keys); } catch (e) { toast(e.message, 'danger'); } };
    const show = async (k) => { try { const r = await api.profileShow(k); setShown({ ...shown, [k]: r.value }); } catch (e) { toast(e.message, 'danger'); } };
    const hide = (k) => { const n = { ...shown }; delete n[k]; setShown(n); };
    return (
      <Card title="Your data" meta="agents only ever see {{profile.key}}; Druzhe fills the value in at the page">
        {(keys || []).length === 0 ? <div className="ba-hint">Nothing saved yet.</div> : keys.map((k) => (
          <div key={k} style={{ display: 'flex', gap: 8, alignItems: 'center', padding: '4px 0' }}>
            <span className="mono" style={{ width: '30%' }}>{k}</span>
            <span className="mono" style={{ flex: 1, color: k in shown ? undefined : 'var(--text-lo)' }}>{k in shown ? shown[k] : '••••••'}</span>
            {k in shown
              ? <Button size="sm" variant="ghost" aria-label={`Hide ${k}`} onClick={() => hide(k)}>Hide</Button>
              : <Button size="sm" variant="ghost" aria-label={`Show ${k}`} onClick={() => show(k)}>Show</Button>}
            <Button size="sm" variant="ghost" aria-label={`Delete ${k}`} onClick={() => { hide(k); act(() => api.profileDelete(k)); }}>✕</Button>
          </div>
        ))}
        <div style={{ display: 'flex', gap: 8, marginTop: 8 }}>
          <Input mono value={key} placeholder="key, e.g. phone" aria-label="Profile key" onChange={(e) => setKey(e.target.value)} />
          <Input mono value={value} placeholder="value" aria-label="Profile value" onChange={(e) => setValue(e.target.value)} />
          <Button size="sm" disabled={!key.trim()} onClick={() => { hide(key.trim()); act(() => api.profilePut(key.trim(), value)); setKey(''); setValue(''); }}>Save value</Button>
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
      const clean = settingsPatch({ ...draft, allowlist: { ...draft.allowlist, default_origins: draft.allowlist.default_origins.filter(Boolean) } }, res.data);
      try {
        res.setData(await api.saveSettings(clean));
        toast('settings saved');
      } catch (e) { toast(e.message, 'danger'); }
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

          <ApprovalsCard draft={draft} setDraft={setDraft} />

          <AgentAccess agents={draft.agents} onChange={(agents) => setDraft({ ...draft, agents })} />

          <YourData api={api} keys={res.data.profile_keys} toast={toast}
            onKeys={(profile_keys) => { res.setData({ ...res.data, profile_keys }); setDraft({ ...draft, profile_keys }); }} />

        </div>
      </div>
    );
  }

  window.BA.pages = Object.assign(window.BA.pages || {}, { Settings, UploadFolders, ApprovalsCard, AgentAccess, YourData });
})();
