/* Settings: the one place for Druzhe's settings (the extension's gear opens this page): approvals,
   agents, sites, folders, your data (the profile values agents fill), tabs ("Any tab", which the
   extension's switch edits too, and the tabs Druzhe may use), updates, token usage, and the models
   standalone runs use. A section nav on the left (a strip on top when narrow) follows the scroll;
   ?page=settings#tabs (or &section=tabs) opens a section. Switches and choices save at once and
   show a "Saved" tick; lists and text keep Save/Discard, shown only while there are changes. Every
   save sends only what changed. */
(function () {
  const { Button, Badge, Field, Input, Select, Seg, Dot, Loading, ErrorLine, PageHead, useAsync } = window.BA.ui;
  const { settingsErrors, settingsPatch, uploadDirError, SECTIONS, fmtAgo } = window.BA.view;

  const NAV = [
    ['approvals', 'Approvals'],
    ['agents', 'Agents'],
    ['sites', 'Sites'],
    ['folders', 'Folders'],
    ['data', 'Your data'],
    ['tabs', 'Tabs'],
    ['updates', 'Updates'],
    ['usage', 'Token usage'],
    ['models', 'Models'],
  ];
  const KINDS = ['anthropic', 'openai', 'openrouter', 'ollama', 'gemini'];
  const TIERS = [
    ['cheap', 'single actions, form fills'],
    ['top', 'planning, recovery'],
    ['vision', 'screenshots when the AX tree is not enough'],
  ];
  const OFF_WARNING = 'Druzhe will send payments, posts and forms without asking you. Anything it does is still logged.';
  const ACCESS = [{ value: 'act', label: 'Can act' }, { value: 'read', label: 'Read only' }, { value: 'off', label: 'Off' }];
  const NO_AUTO = { save: () => {}, saved: null, busy: null };

  // Stroke icons for the quiet buttons and tab rows; currentColor, 16px.
  const ICONS = {
    eye: 'M1.5 8s2.5-4.5 6.5-4.5S14.5 8 14.5 8 12 12.5 8 12.5 1.5 8 1.5 8zM8 10a2 2 0 1 0 0-4 2 2 0 0 0 0 4z',
    eyeOff: 'M2 2l12 12M6.6 3.7A6.6 6.6 0 0 1 8 3.5c4 0 6.5 4.5 6.5 4.5a11 11 0 0 1-1.9 2.4M4.2 5A11 11 0 0 0 1.5 8S4 12.5 8 12.5c1 0 1.9-.3 2.7-.7M6.6 6.6a2 2 0 0 0 2.8 2.8',
    edit: 'M11 2.5l2.5 2.5L6 12.5H3.5V10L11 2.5z',
    trash: 'M2.5 4h11M6 4V2.5h4V4M4 4l.7 9.5h6.6L12 4',
    x: 'M4 4l8 8M12 4l-8 8',
    globe: 'M8 14.5A6.5 6.5 0 1 0 8 1.5a6.5 6.5 0 0 0 0 13zM1.5 8h13M8 1.5c1.8 1.8 2.6 4 2.6 6.5S9.8 12.7 8 14.5C6.2 12.7 5.4 10.5 5.4 8S6.2 3.3 8 1.5z',
    check: 'M3 8.5l3 3 7-7',
  };
  function Icon({ name }) {
    return (
      <svg width="16" height="16" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.4" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
        <path d={ICONS[name]} />
      </svg>
    );
  }
  function IconButton({ icon, label, ...rest }) {
    return <Button size="sm" variant="ghost" className="ba-icon-btn" aria-label={label} title={label.replace(/ .*/, '')} {...rest}><Icon name={icon} /></Button>;
  }

  function Saved({ on }) {
    return <span className="ba-saved" data-on={on ? '' : undefined} aria-live="polite">{on && <React.Fragment><Icon name="check" />Saved</React.Fragment>}</span>;
  }

  // An on/off switch: a real checkbox (role=switch) so keyboard, labels and tests treat it as one.
  function Switch({ id, label, checked, disabled, onChange }) {
    return (
      <span className="ba-switch">
        <input type="checkbox" role="switch" id={id} aria-label={label} checked={checked} disabled={disabled} onChange={onChange} />
        <span aria-hidden="true" />
      </span>
    );
  }

  // One setting: label and a one-line description on the left, the control on the right.
  function Row({ label, desc, htmlFor, tone, children, wide }) {
    return (
      <div className="ba-set-row" data-tone={tone} data-wide={wide ? '' : undefined}>
        <div className="ba-set-text">
          {label && (htmlFor ? <label htmlFor={htmlFor} className="ba-set-label">{label}</label> : <div className="ba-set-label">{label}</div>)}
          {desc && <div className="ba-set-desc">{desc}</div>}
        </div>
        {children && <div className="ba-set-control">{children}</div>}
      </div>
    );
  }

  // A switch row that saves at once.
  function SwitchRow({ id, label, desc, checked, disabled, onChange, saved, tone }) {
    return (
      <Row label={label} desc={desc} htmlFor={`set-${id}`} tone={tone}>
        <Saved on={saved} />
        <Switch id={`set-${id}`} label={label} checked={checked} disabled={disabled} onChange={(e) => onChange(e.target.checked)} />
      </Row>
    );
  }

  // A section: title, one-line description, rows; `bar` (Save/Discard) sticks to its bottom.
  function Section({ id, title, desc, badge, tone, bar, children }) {
    return (
      <section className="ba-card ba-set" id={id} tabIndex={-1} data-tone={tone} aria-labelledby={`${id}-title`}>
        <header className="ba-set-head">
          <div style={{ minWidth: 0 }}>
            <h2 id={`${id}-title`}>{title}</h2>
            <p>{desc}</p>
          </div>
          {badge}
        </header>
        <div className="ba-set-body">{children}</div>
        {bar}
      </section>
    );
  }

  // A list of values (sites, folders) with a remove × each and an inline add field; Enter adds.
  function ListEditor({ items, onChange, label, placeholder, addLabel, empty, validate, hint }) {
    const [next, setNext] = React.useState('');
    const list = items || [];
    const v = next.trim();
    const error = v ? (validate && validate(v)) || (list.includes(v) ? 'already listed' : null) : null;
    const add = (e) => { e.preventDefault(); if (!v || error) return; onChange(list.concat([v])); setNext(''); };
    return (
      <div className="ba-list">
        {list.length === 0 ? <div className="ba-list-empty">{empty}</div> : (
          <ul>{list.map((d) => (
            <li key={d}>
              <span className="mono">{d}</span>
              <IconButton icon="x" label={`Remove ${d}`} onClick={() => onChange(list.filter((x) => x !== d))} />
            </li>
          ))}</ul>
        )}
        <form className="ba-list-add" onSubmit={add}>
          <Field error={error} hint={hint}>
            <Input mono value={next} placeholder={placeholder} aria-label={label} onChange={(e) => setNext(e.target.value)} />
          </Field>
          <Button size="sm" type="submit" disabled={!v || !!error}>{addLabel}</Button>
        </form>
      </div>
    );
  }

  // Unsaved changes in a list or text section: Discard and Save, stuck to the section's bottom.
  function SaveBar({ busy, bad, onDiscard, onSave }) {
    return (
      <div className="ba-set-bar" role="region" aria-label="Unsaved changes">
        <Dot tone="warn" /><span>Unsaved changes</span>
        <Button size="sm" variant="ghost" disabled={busy} onClick={onDiscard} style={{ marginLeft: 'auto' }}>Discard</Button>
        <Button size="sm" variant="primary" disabled={busy || bad} onClick={onSave}>{busy ? 'Saving…' : 'Save'}</Button>
      </div>
    );
  }

  function TierRow({ tier, hint, value, providers, onChange, error }) {
    const auto = value === 'auto';
    const [pid, ...rest] = auto ? ['auto'] : String(value || '').split('/');
    const model = rest.join('/');
    return (
      <div className="ba-tier-row">
        <div><div className="mono" style={{ color: `var(--tier-${tier})` }}>{tier}</div><div className="ba-set-desc">{hint}</div></div>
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

  // guard.upload_dirs: the only folders `upload` may read files from.
  function UploadFolders({ dirs, onChange, bar }) {
    return (
      <Section id="folders" title="Folders" desc="Uploads may only read files from these folders." bar={bar}>
        <ListEditor items={dirs} onChange={onChange} label="Upload folder" placeholder="~/Documents/cv" addLabel="Add folder"
          empty="No folders yet: every upload asks you to allow its folder first." validate={uploadDirError}
          hint="Absolute or ~/ path to an existing folder; not your whole home folder." />
      </Section>
    );
  }

  // approvals.mode, approvals.trusted_sites and native_dialog. Turning approvals off is a caution
  // switch: it takes a second, explicit click, then saves at once like the other switches.
  function ApprovalsCard({ draft, setDraft, bar, go, auto = NO_AUTO }) {
    const [confirming, setConfirming] = React.useState(false);
    const off = draft.approvals_mode === 'off';
    return (
      <Section id="approvals" title="Approvals" desc="When and where Druzhe asks you before it sends anything." bar={bar} tone={off ? 'warn' : undefined}
        badge={off ? <Badge tone="warn">Approvals off</Badge> : <Badge tone="accent">Asking</Badge>}>
        <Row desc={off ? 'Approvals are off: Druzhe never asks, profile values on any site included, and everything is still logged. Only CAPTCHAs come to you. Permission prompts from your agent app (Claude Code, Codex) are its own: allow the druzhe tools there.' : 'Druzhe asks you before anything that sends data: forms, posts, payments.'} />
        <Row label="Trusted sites" desc="No asking when a page on one of these sites sends to one of them. Anything going elsewhere, or from another site's frame, is still asked and logged. Without http:// a site is trusted over https only." wide>
          <ListEditor items={draft.trusted_sites} onChange={(trusted_sites) => setDraft({ ...draft, trusted_sites })} label="Trusted site" placeholder="shop.example.com" addLabel="Add site"
            empty="None: Druzhe asks on every site." />
        </Row>
        <SwitchRow id="native" label="Also ask in a system dialog" checked={draft.native_dialog === true} disabled={auto.busy === 'native_dialog'} saved={auto.saved === 'native_dialog'}
          desc="Off: approvals appear in the extension (side panel, popup, a Chrome notification) and on this dashboard; the system dialog shows only when neither is open."
          onChange={(on) => auto.save('native_dialog', { native_dialog: on })} />
        <SwitchRow id="noask" tone="warn" label="Don't ask me (all sites)" checked={off || confirming} disabled={auto.busy === 'approvals_mode'} saved={auto.saved === 'approvals_mode'}
          desc="Caution: Druzhe then sends forms, posts and payments with no approval. Off by default. CAPTCHAs still come to you; agents still never see your profile values."
          onChange={(on) => { if (on) setConfirming(true); else { setConfirming(false); auto.save('approvals_mode', { approvals_mode: 'ask' }); } }} />
        {confirming && !off && (
          <div className="ba-set-confirm" role="alertdialog" aria-label="Turn approvals off?">
            <div style={{ fontWeight: 600 }}>{OFF_WARNING}</div>
            <div style={{ display: 'flex', gap: 8, flexWrap: 'wrap' }}>
              <Button size="sm" onClick={() => setConfirming(false)}>Keep asking</Button>
              <Button size="sm" variant="danger" onClick={() => { setConfirming(false); auto.save('approvals_mode', { approvals_mode: 'off' }); }}>Turn approvals off</Button>
            </div>
          </div>
        )}
        <Row label="Remembered buttons" desc="Buttons you chose to always allow or always ask.">
          <Button size="sm" onClick={() => go && go('approvals')}>Open →</Button>
        </Row>
      </Section>
    );
  }

  // [agents.<id>] access: Can act, Read only (look, read, navigate) or Off (every tool refused).
  function AgentAccess({ agents, onChange, auto = NO_AUTO }) {
    return (
      <Section id="agents" title="Agents" desc="What each agent may do through Druzhe.">
        {(agents || []).map((a) => (
          <Row key={a.id} label={a.label}>
            <Saved on={auto.saved === `agent:${a.id}`} />
            <Seg label={`${a.label} access`} value={a.access} items={ACCESS} onChange={(access) => { if (access !== a.access) onChange({ ...a, access }); }} />
          </Row>
        ))}
        <Row desc="Read only: looks, reads and navigates; never clicks, types, uploads or runs flows. Off: every tool is refused, and the agent is told why." />
        <Row tone="warn" desc="A convenience, not a lock: agents are told apart by the name they report, and an agent that can run commands on this computer can still use the druzhe command line." />
      </Section>
    );
  }

  // The profile (vault). Saved at once, not with the draft; a value is fetched only on Show or Edit.
  function YourData({ api, keys, onKeys, toast }) {
    const [shown, setShown] = React.useState({});
    const [editing, setEditing] = React.useState(null);
    const [key, setKey] = React.useState('');
    const [value, setValue] = React.useState('');
    const act = async (work) => { try { onKeys((await work()).keys); return true; } catch (e) { toast(e.message, 'danger'); return false; } };
    const fetch = async (k) => { try { return (await api.profileShow(k)).value; } catch (e) { toast(e.message, 'danger'); return null; } };
    const show = async (k) => { const v = await fetch(k); if (v != null) setShown({ ...shown, [k]: v }); };
    const hide = (k) => { const n = { ...shown }; delete n[k]; setShown(n); };
    const edit = async (k) => { const v = await fetch(k); if (v != null) setEditing({ key: k, value: v }); };
    const saveEdit = async (e) => { e.preventDefault(); if (await act(() => api.profilePut(editing.key, editing.value))) { hide(editing.key); setEditing(null); } };
    const add = (e) => { e.preventDefault(); const k = key.trim(); if (!k) return; hide(k); act(() => api.profilePut(k, value)); setKey(''); setValue(''); };
    return (
      <Section id="data" title="Your data" desc="Agents only ever see {{profile.key}}; Druzhe fills the value in at the page. Saved at once.">
        {(keys || []).length === 0 ? <Row desc="Nothing saved yet." /> : (
          <div className="ba-table-wrap">
            <table className="ba-table ba-data">
              <thead><tr><th>Key</th><th>Value</th><th><span className="ba-sr">Actions</span></th></tr></thead>
              <tbody>{keys.map((k) => (editing && editing.key === k ? (
                <tr key={k}>
                  <td className="mono">{k}</td>
                  <td colSpan={2}>
                    <form className="ba-list-add" onSubmit={saveEdit}>
                      <Input mono autoFocus value={editing.value} aria-label={`Value of ${k}`} onChange={(e) => setEditing({ ...editing, value: e.target.value })} />
                      <Button size="sm" variant="ghost" onClick={() => setEditing(null)}>Cancel</Button>
                      <Button size="sm" variant="primary" type="submit">Save</Button>
                    </form>
                  </td>
                </tr>
              ) : (
                <tr key={k}>
                  <td className="mono">{k}</td>
                  <td className="mono ba-data-value" data-masked={k in shown ? undefined : ''}>{k in shown ? shown[k] : '••••••'}</td>
                  <td className="ba-data-actions">
                    {k in shown
                      ? <IconButton icon="eyeOff" label={`Hide ${k}`} onClick={() => hide(k)} />
                      : <IconButton icon="eye" label={`Show ${k}`} onClick={() => show(k)} />}
                    <IconButton icon="edit" label={`Edit ${k}`} onClick={() => edit(k)} />
                    <IconButton icon="trash" label={`Delete ${k}`} onClick={() => { hide(k); act(() => api.profileDelete(k)); }} />
                  </td>
                </tr>
              )))}</tbody>
            </table>
          </div>
        )}
        <form className="ba-list-add ba-data-add" onSubmit={add}>
          <Input mono value={key} placeholder="key, e.g. phone" aria-label="Profile key" onChange={(e) => setKey(e.target.value)} />
          <Input mono value={value} placeholder="value" aria-label="Profile value" onChange={(e) => setValue(e.target.value)} />
          <Button size="sm" type="submit" disabled={!key.trim()}>Save value</Button>
        </form>
      </Section>
    );
  }

  // Settings › Tabs: "Any tab" (the extension's side panel switch is the same setting), "Work in the background"
  // (Druzhe stays out of the way), "Close tabs when done" and the tabs Druzhe may use, each with a way to take it back.
  function TabsCard({ api, toast, anyTab, onAnyTab, background, onBackground, closeWhenDone, onCloseWhenDone, busy, saved, connection }) {
    const c = connection;
    const tabs = (c && c.tabs) || [];
    const used = tabs.filter((t) => t.owner);
    const others = tabs.filter((t) => !t.owner);
    const act = async (work) => { try { await work(); } catch (e) { toast(e.message, 'danger'); } };
    const row = (t, action) => (
      <li key={t.id} className="ba-tab-row">
        <span className="ba-tab-icon"><Icon name="globe" /></span>
        <div style={{ minWidth: 0, flex: 1 }}>
          <div className="ba-ellipsis">{t.name && <strong>{t.name} · </strong>}{t.title || 'untitled'}</div>
          <div className="mono ba-ellipsis ba-set-desc">{t.url}</div>
        </div>
        {action}
      </li>
    );
    return (
      <Section id="tabs" title="Tabs" desc="The tabs Druzhe may use, and taking them back.">
        <SwitchRow id="anytab" label="Any tab" checked={anyTab === true} disabled={busy} saved={saved} onChange={onAnyTab}
          desc="Druzhe can read and act in every tab you have open. Off: only the tabs it opened and the ones you hand it. The extension's side panel has the same switch." />
        <SwitchRow id="background" label="Work in the background" checked={background === true} disabled={busy} saved={saved} onChange={onBackground}
          desc="Druzhe's tabs open behind yours, in its Druzhe tab group, and never come to the front, so you keep working while it does. A check only you can pass, like a captcha, still shows you its tab. Off: its tabs come to the front." />
        <SwitchRow id="closetabs" label="Close tabs when done" checked={closeWhenDone === true} disabled={busy} saved={saved} onChange={onCloseWhenDone}
          desc="When an agent's task ends (10 minutes without a call, or it disconnects), Druzhe closes the tabs that task opened. Your own tabs are never closed. Off: they stay, and the next task on the same site reuses them." />
        <div className="ba-set-sub">In use</div>
        {used.length === 0
          ? <Row desc={c && c.status === 'connected' ? 'No tabs in use. Druzhe opens its own, or hand it one from the extension\'s side panel.' : 'Not connected to Chrome.'} />
          : <ul className="ba-tab-list">{used.map((t) => {
            const label = t.owner === 'agent' ? 'Close' : 'Detach';
            return row(t, <React.Fragment>
              <Badge tone={t.owner === 'agent' ? 'accent' : 'outline'}>{t.owner === 'agent' ? 'Agent' : 'You'}</Badge>
              <Button size="sm" aria-label={`${label} ${t.title || t.url}`} onClick={() => act(() => api.releaseTab(t.id))}>{label}</Button>
            </React.Fragment>);
          })}</ul>}
        {others.length > 0 && (
          <React.Fragment>
            <div className="ba-set-sub">Other open tabs</div>
            <ul className="ba-tab-list">{others.map((t) => row(t, <Button size="sm" aria-label={`Attach ${t.title || t.url}`} onClick={() => act(() => api.attachTab(t.id))} disabled={c.status !== 'connected'}>Attach</Button>))}</ul>
          </React.Fragment>
        )}
      </Section>
    );
  }

  // Providers and tier mapping: only `druzhe run` with the user's own API keys needs them, so the
  // section starts collapsed.
  function ModelsCard({ draft, setDraft, errs, bar }) {
    const [open, setOpen] = React.useState(false);
    const setProvider = (i, patch) => setDraft({ ...draft, providers: draft.providers.map((p, k) => (k === i ? { ...p, ...patch } : p)) });
    return (
      <Section id="models" title="Models (standalone runs)" desc="Only needed for druzhe run with your own API keys; agents like Claude Code use their own model." bar={bar}
        badge={<Button size="sm" variant="ghost" aria-expanded={open} aria-controls="models-body" onClick={() => setOpen(!open)}>{open ? 'Hide' : 'Show'}</Button>}>
        {!open ? <Row desc={`${draft.providers.length} ${draft.providers.length === 1 ? 'provider' : 'providers'} · tiers ${['cheap', 'top', 'vision'].map((t) => draft.tiers[t]).join(', ')}`} /> : (
          <div id="models-body" className="ba-grid" style={{ gap: 16, paddingTop: 12 }}>
            <div>
              <div style={{ display: 'flex', alignItems: 'center', gap: 8, marginBottom: 8, flexWrap: 'wrap' }}>
                <span className="ba-set-label">Providers</span>
                <span className="ba-set-desc">keys are env: references; the key itself never touches this page</span>
                <Button size="sm" style={{ marginLeft: 'auto' }} onClick={() => setDraft({ ...draft, providers: draft.providers.concat([{ id: '', kind: 'openai', base_url: null, api_key: '', key_present: false }]) })}>+ Add provider</Button>
              </div>
              <div className="ba-table-wrap"><table className="ba-table">
                <thead><tr><th>Id</th><th>Kind</th><th>Base URL</th><th>API key</th><th></th></tr></thead>
                <tbody>{draft.providers.map((p, i) => (
                  <tr key={i}>
                    <td style={{ minWidth: 130 }}><Field error={errs['provider:' + p.id]}><Input mono value={p.id} onChange={(e) => setProvider(i, { id: e.target.value.trim() })} aria-label="Provider id" /></Field></td>
                    <td style={{ minWidth: 130 }}><Select value={p.kind} options={KINDS} onChange={(e) => setProvider(i, { kind: e.target.value })} aria-label="Provider kind" /></td>
                    <td style={{ minWidth: 200 }}><Input mono value={p.base_url || ''} placeholder="default" onChange={(e) => setProvider(i, { base_url: e.target.value || null })} aria-label="Base URL" /></td>
                    <td style={{ minWidth: 220 }}>
                      <Field error={errs['key:' + p.id]} hint={p.api_key ? <span style={{ display: 'inline-flex', gap: 6, alignItems: 'center' }}><Dot tone={p.key_present ? 'ok' : 'warn'} />{p.key_present ? 'env var is set' : 'env var not set in the daemon'}</span> : 'no key (ollama, local)'}>
                        <Input mono value={p.api_key || ''} placeholder="env:ANTHROPIC_API_KEY" onChange={(e) => setProvider(i, { api_key: e.target.value || null })} aria-label="API key reference" />
                      </Field>
                    </td>
                    <td><IconButton icon="x" label={`Remove ${p.id || 'provider'}`} onClick={() => setDraft({ ...draft, providers: draft.providers.filter((_, k) => k !== i) })} /></td>
                  </tr>
                ))}</tbody>
              </table></div>
            </div>
            <div>
              <div className="ba-set-label">Tier mapping</div>
              <div className="ba-set-desc">Replay needs no model; escalation goes cheap → top → vision.</div>
              {TIERS.map(([tier, hint]) => (
                <TierRow key={tier} tier={tier} hint={hint} value={draft.tiers[tier]} providers={draft.providers.filter((p) => p.id)}
                  error={errs['tier:' + tier]} onChange={(v) => setDraft({ ...draft, tiers: { ...draft.tiers, [tier]: v } })} />
              ))}
            </div>
          </div>
        )}
      </Section>
    );
  }

  // Settings › Updates: versions, "Check now", Update (only when newer), and the two [updates]
  // switches. An unpacked extension isn't updated by Chrome: say how to rebuild it.
  function UpdatesCard({ api, toast, status, draft, auto = NO_AUTO }) {
    const [st, setSt] = React.useState(null);
    const u = st || status;
    const prefs = draft.updates || { check: true, auto_install: false };
    const act = async (work) => { try { setSt(await work()); } catch (e) { toast(e.message, 'danger'); } };
    const set = (k, on) => auto.save(`updates.${k}`, { updates: { ...prefs, [k]: on } });
    return (
      <Section id="updates" title="Updates" desc="One request a day to GitHub; nothing when checks are off."
        badge={u && u.available ? <Badge tone="accent">{u.latest} available</Badge> : null}>
        {u ? (
          <div className="ba-versions">
            <div><span className="eyebrow">This version</span><span className="mono">{u.current}</span></div>
            <div><span className="eyebrow">Latest</span><span className="mono">{u.latest ? (u.available ? `${u.latest} (new)` : u.latest) : 'not checked yet'}</span></div>
            <div><span className="eyebrow">Last checked</span><span className="mono">{u.checked_at_ms ? fmtAgo(u.checked_at_ms / 1000) : 'never'}</span></div>
          </div>
        ) : <Row desc="No update info from the daemon." />}
        {u && (u.progress || u.error) && <Row tone={u.error ? 'danger' : undefined} desc={u.error || u.progress} />}
        <div className="ba-set-actions">
          <Button size="sm" disabled={!prefs.check} onClick={() => act(() => api.checkUpdates())}>Check now</Button>
          {u && u.available && !u.progress && <Button size="sm" variant="primary" onClick={() => act(() => api.installUpdate())}>Update to {u.latest}</Button>}
          {u && u.url && <a className="ba-btn ghost sm" href={u.url} target="_blank" rel="noopener">What's new ↗</a>}
        </div>
        <SwitchRow id="upcheck" label="Check for updates" desc="Once a day. Off: Druzhe never asks GitHub."
          checked={prefs.check} disabled={auto.busy === 'updates.check'} saved={auto.saved === 'updates.check'} onChange={(on) => set('check', on)} />
        <SwitchRow id="upauto" label="Install updates by itself" desc="While nothing runs, then tells you."
          checked={prefs.auto_install} disabled={!prefs.check || auto.busy === 'updates.auto_install'} saved={auto.saved === 'updates.auto_install'} onChange={(on) => set('auto_install', on)} />
        {u && u.extension_outdated && (
          <Row tone="warn" desc={<span>Your extension is unpacked ({u.extension.version}), so Chrome won't update it; rebuild it with <code>npm --prefix extension run build</code> and reload it in chrome://extensions.</span>} />
        )}
      </Section>
    );
  }

  // The section a link asks for: ?section=… (in-app links) or #… (shareable anchors; a #token=…
  // fragment is the API's and never names a section).
  function wantedSection(params) {
    if (params && params.section) return params.section;
    const h = typeof location !== 'undefined' ? String(location.hash || '').replace(/^#/, '') : '';
    return NAV.some(([id]) => id === h) ? h : null;
  }

  // The section nav: anchors, the one in view marked aria-current.
  function SectionNav({ current, onPick }) {
    return (
      <nav className="ba-set-nav" aria-label="Settings sections">
        {NAV.map(([id, label]) => (
          <a key={id} href={`#${id}`} aria-current={current === id ? 'true' : undefined} onClick={(e) => onPick(e, id)}>{label}</a>
        ))}
      </nav>
    );
  }

  const pick = (o, keys) => Object.fromEntries(keys.filter((k) => k in o).map((k) => [k, o[k]]));
  // Which section a settingsErrors key belongs to.
  const errSection = (k) => (k.startsWith('upload:') ? 'folders' : 'models');

  function Settings({ api, toast, live, go, params }) {
    const res = useAsync(() => api.settings(), [api]);
    const [edited, setDraft] = React.useState(null);
    const [busy, setBusy] = React.useState(null);
    const [saved, setSaved] = React.useState(null);
    const wanted = wantedSection(params);
    const [current, setCurrent] = React.useState(wanted || NAV[0][0]);
    React.useEffect(() => {
      const el = wanted && res.data && document.getElementById(wanted);
      if (el && el.scrollIntoView) { el.scrollIntoView({ block: 'start' }); setCurrent(wanted); }
    }, [wanted, !!res.data]);
    // Follow the scroll: the current section is the last one whose top has passed a third of the
    // viewport (or the last section at the very bottom).
    React.useEffect(() => {
      if (!res.data) return undefined;
      let frame = 0;
      const onScroll = () => {
        cancelAnimationFrame(frame);
        frame = requestAnimationFrame(() => {
          const line = window.innerHeight / 3;
          let at = NAV[0][0];
          for (const [id] of NAV) { const el = document.getElementById(id); if (el && el.getBoundingClientRect().top <= line) at = id; }
          if (window.innerHeight + window.scrollY >= document.documentElement.scrollHeight - 2) at = NAV[NAV.length - 1][0];
          setCurrent(at);
        });
      };
      window.addEventListener('scroll', onScroll, { passive: true });
      return () => { window.removeEventListener('scroll', onScroll); cancelAnimationFrame(frame); };
    }, [!!res.data]);
    // On narrow screens the nav is a strip: keep the current link in view.
    React.useEffect(() => {
      const a = typeof document !== 'undefined' && document.querySelector('.ba-set-nav [aria-current]');
      if (a && a.scrollIntoView) a.scrollIntoView({ block: 'nearest', inline: 'nearest' });
    }, [current]);
    React.useEffect(() => {
      if (!saved) return undefined;
      const t = setTimeout(() => setSaved(null), 1800);
      return () => clearTimeout(t);
    }, [saved]);

    const loaded = res.data;
    const draft = edited || loaded;
    if (!draft) return <div className="ba-page"><PageHead title="Settings" /><ErrorLine error={res.error} onRetry={res.reload} />{!res.error && <Loading />}</div>;

    const errs = settingsErrors(draft);
    // Saves `patch`, then shows what was saved for those fields only: other unsaved edits stay.
    const commit = async (tag, patch, keys) => {
      setBusy(tag);
      try {
        const next = await api.saveSettings(patch);
        res.setData(next);
        if (edited) setDraft({ ...edited, ...pick(next, keys), profile_keys: next.profile_keys });
        setBusy(null);
        return true;
      } catch (e) { toast(e.message, 'danger'); setBusy(null); return false; }
    };
    // Switches and choices: saved at once, with a tick.
    const auto = { busy, saved, save: async (tag, patch) => { if (await commit(tag, patch, Object.keys(patch))) setSaved(tag); } };
    // Lists and text: Discard and Save, shown while the section has changes.
    const bar = (sec) => {
      const patch = settingsPatch(draft, loaded, SECTIONS[sec]);
      if (Object.keys(patch).length === 0) return null;
      const bad = Object.keys(errs).some((k) => errSection(k) === sec);
      return <SaveBar busy={busy === sec} bad={bad} onDiscard={() => setDraft({ ...draft, ...pick(loaded, SECTIONS[sec]) })}
        onSave={async () => { if (await commit(sec, patch, SECTIONS[sec])) toast('saved'); }} />;
    };
    const onPick = (e, id) => {
      const el = document.getElementById(id);
      if (!el) return;
      e.preventDefault();
      el.scrollIntoView({ block: 'start', behavior: 'smooth' });
      history.replaceState(null, '', location.pathname + location.search + '#' + id);
      setCurrent(id);
      el.focus({ preventScroll: true });
    };

    return (
      <div className="ba-page ba-settings">
        <PageHead title="Settings" sub="All of Druzhe's settings. Switches save at once; lists save with their section's Save." />
        <div className="ba-settings-layout">
          <SectionNav current={current} onPick={onPick} />
          <div className="ba-settings-main">
            <ApprovalsCard draft={draft} setDraft={setDraft} go={go} auto={auto} bar={bar('approvals')} />

            <AgentAccess agents={draft.agents} auto={auto}
              onChange={(a) => auto.save(`agent:${a.id}`, { agents: [a] })} />

            <Section id="sites" title="Sites" desc="The sites Druzhe may open. Empty: any site; otherwise any other site is blocked." bar={bar('sites')}>
              <ListEditor items={draft.allowlist.default_origins} label="Allowed site" placeholder="https://shop.example.com" addLabel="Add site"
                empty="Any site: no list yet." hint="* matches a subdomain, e.g. https://*.substack.com"
                onChange={(default_origins) => setDraft({ ...draft, allowlist: { ...draft.allowlist, default_origins } })} />
            </Section>

            <UploadFolders dirs={draft.upload_dirs} onChange={(upload_dirs) => setDraft({ ...draft, upload_dirs })} bar={bar('folders')} />

            <YourData api={api} keys={draft.profile_keys} toast={toast}
              onKeys={(profile_keys) => { res.setData({ ...loaded, profile_keys }); if (edited) setDraft({ ...edited, profile_keys }); }} />

            <TabsCard api={api} toast={toast} connection={live && live.connection} anyTab={draft.any_tab}
              background={draft.background} closeWhenDone={draft.close_tabs_when_done}
              busy={['any_tab', 'background', 'close_tabs_when_done'].includes(busy)} saved={['any_tab', 'background', 'close_tabs_when_done'].includes(saved)}
              onAnyTab={(on) => auto.save('any_tab', { any_tab: on })}
              onBackground={(on) => auto.save('background', { background: on })}
              onCloseWhenDone={(on) => auto.save('close_tabs_when_done', { close_tabs_when_done: on })} />

            <UpdatesCard api={api} toast={toast} status={live && live.update} draft={draft} auto={auto} />

            <Section id="usage" title="Token usage" desc="Where the Overview page gets token counts.">
              <SwitchRow id="agentlogs" label="Read my agents' logs" checked={draft.read_agent_logs !== false} disabled={busy === 'read_agent_logs'} saved={saved === 'read_agent_logs'}
                desc="Claude Code and Codex. Only usage numbers and the first words of each request are read; nothing is stored. Off: tokens are estimated from what Druzhe sent."
                onChange={(on) => auto.save('read_agent_logs', { read_agent_logs: on })} />
            </Section>

            <ModelsCard draft={draft} setDraft={setDraft} errs={errs} bar={bar('models')} />
          </div>
        </div>
      </div>
    );
  }

  window.BA.pages = Object.assign(window.BA.pages || {}, { Settings, UploadFolders, ApprovalsCard, AgentAccess, YourData, TabsCard, ModelsCard, UpdatesCard });
})();
