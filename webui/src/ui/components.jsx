/* Shared primitives. Styling lives in tokens/base.css (.ba-*); components only pick classes and tones.
   Exposed as window.BA.ui for the page modules. */
const { fmtUsd, fmtTokens } = window.BA.view;

function cx(...xs) {
  return xs.filter(Boolean).join(' ');
}

function Button({ variant, size, className, ...rest }) {
  return <button type="button" className={cx('ba-btn', variant, size, className)} {...rest} />;
}

function Badge({ tone, children, title }) {
  return <span className="ba-badge" data-tone={tone} title={title}>{children}</span>;
}

function Dot({ tone, pulse, title }) {
  return <span className="ba-dot" data-tone={tone} data-pulse={pulse ? '' : undefined} title={title} />;
}

function StatusBadge({ status }) {
  const tone = window.BA.view.tone(status);
  return <Badge tone={tone}><Dot tone={tone} pulse={status === 'running'} />{String(status).replace('_', ' ')}</Badge>;
}

function Tier({ tier }) {
  return <span className="ba-tier" style={{ '--tier-color': `var(--tier-${tier})` }}>{tier}</span>;
}

function Card({ title, meta, actions, children, pad = true, className, style }) {
  return (
    <section className={cx('ba-card', className)} style={style}>
      {(title || actions) && (
        <header className="ba-card-head">
          {title && <h2>{title}</h2>}
          {meta && <span className="mono" style={{ fontSize: 'var(--fs-micro)', color: 'var(--text-lo)' }}>{meta}</span>}
          {actions && <div style={{ marginLeft: 'auto', display: 'flex', gap: 6, alignItems: 'center' }}>{actions}</div>}
        </header>
      )}
      {pad ? <div className="ba-card-body">{children}</div> : children}
    </section>
  );
}

function Field({ label, hint, error, children }) {
  return (
    <label className="ba-field">
      {label && <span className="ba-label">{label}</span>}
      {children}
      {error ? <span className="ba-hint" style={{ color: 'var(--danger)' }}>{error}</span> : hint && <span className="ba-hint">{hint}</span>}
    </label>
  );
}

function Input({ mono, className, ...rest }) {
  return <input className={cx('ba-input', mono && 'mono', className)} spellCheck={false} {...rest} />;
}

function Select({ options, className, ...rest }) {
  return (
    <select className={cx('ba-select', className)} {...rest}>
      {options.map((o) => (typeof o === 'string'
        ? <option key={o} value={o}>{o}</option>
        : <option key={o.value} value={o.value}>{o.label}</option>))}
    </select>
  );
}

function Seg({ value, onChange, items }) {
  return (
    <div className="ba-seg" role="group">
      {items.map((it) => (
        <button key={it.value} type="button" aria-pressed={value === it.value} onClick={() => onChange(it.value)}>{it.label}</button>
      ))}
    </div>
  );
}

function Modal({ title, onClose, children, footer }) {
  React.useEffect(() => {
    const onKey = (e) => { if (e.key === 'Escape') onClose(); };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [onClose]);
  return (
    <div className="ba-scrim" onMouseDown={(e) => { if (e.target === e.currentTarget) onClose(); }}>
      <div className="ba-dialog" role="dialog" aria-modal="true" aria-label={title}>
        <header className="ba-card-head">
          <h2>{title}</h2>
          <Button variant="ghost" size="sm" onClick={onClose} style={{ marginLeft: 'auto' }} aria-label="Close">✕</Button>
        </header>
        <div className="ba-card-body">{children}</div>
        {footer && <footer className="ba-card-head" style={{ borderTop: '1px solid var(--border-faint)', borderBottom: 0, justifyContent: 'flex-end' }}>{footer}</footer>}
      </div>
    </div>
  );
}

function Empty({ children }) {
  return <div className="ba-empty">{children}</div>;
}

function Loading({ label }) {
  return <div className="ba-empty" style={{ display: 'flex', gap: 10, justifyContent: 'center', alignItems: 'center' }}><span className="ba-spin" />{label || 'loading…'}</div>;
}

function ErrorLine({ error, onRetry }) {
  if (!error) return null;
  return (
    <div className="ba-well mono" style={{ display: 'flex', gap: 10, alignItems: 'center', padding: '9px 12px', color: 'var(--danger)', fontSize: 'var(--fs-label)', marginBottom: 12 }}>
      <span>✕ {error.status ? `${error.status} ` : ''}{error.message || String(error)}</span>
      {onRetry && <Button size="sm" variant="ghost" onClick={onRetry} style={{ marginLeft: 'auto' }}>retry</Button>}
    </div>
  );
}

function PageHead({ title, sub, children }) {
  return (
    <div className="ba-page-head">
      <div>
        <h1>{title}</h1>
        {sub && <div className="sub">{sub}</div>}
      </div>
      {children && <div style={{ marginLeft: 'auto', display: 'flex', gap: 8, alignItems: 'center', flexWrap: 'wrap' }}>{children}</div>}
    </div>
  );
}

// Big mono readout: label above, value below.
function Stat({ label, value, sub, tone }) {
  return (
    <div style={{ minWidth: 0 }}>
      <div className="eyebrow">{label}</div>
      <div className="mono" style={{ fontSize: 22, fontWeight: 500, color: tone ? `var(--${tone})` : 'var(--text-hi)', lineHeight: 1.25, overflowWrap: 'anywhere' }}>{value}</div>
      {sub && <div className="mono" style={{ fontSize: 'var(--fs-micro)', color: 'var(--text-lo)' }}>{sub}</div>}
    </div>
  );
}

function Totals({ totals }) {
  const t = totals || {};
  return (
    <span className="mono" style={{ fontSize: 'var(--fs-label)', color: 'var(--text-mid)' }}>
      {t.llm_calls || 0} calls · {fmtTokens(t.input_tokens)} in · {fmtTokens(t.output_tokens)} out · {fmtUsd(t.cost_usd)}
    </span>
  );
}

// Two-part bar: replay share (green) vs LLM steps (tier-top). share is 0..1 or null.
function ShareBar({ share, width }) {
  return (
    <div className="ba-meter" style={{ width: width || '100%' }} title={share == null ? 'no steps' : `${Math.round(share * 100)}% replay`}>
      {share != null && <span style={{ width: `${share * 100}%`, background: 'var(--tier-replay)' }} />}
      {share != null && <span style={{ width: `${(1 - share) * 100}%`, background: 'var(--tier-top)', opacity: 0.75 }} />}
    </div>
  );
}

// Fetch helper: {data, error, loading, reload, setData}. `fn` is re-run when deps change.
function useAsync(fn, deps) {
  const [st, setSt] = React.useState({ data: null, error: null, loading: true });
  const seq = React.useRef(0);
  const run = React.useCallback(() => {
    const n = ++seq.current;
    setSt((s) => ({ ...s, loading: true, error: null }));
    return fn().then(
      (data) => { if (n === seq.current) setSt({ data, error: null, loading: false }); return data; },
      (error) => { if (n === seq.current) setSt((s) => ({ ...s, error, loading: false })); },
    );
  }, deps);
  React.useEffect(() => { run(); }, [run]);
  const setData = (data) => setSt((s) => ({ ...s, data: typeof data === 'function' ? data(s.data) : data }));
  return { ...st, reload: run, setData };
}

function download(name, obj) {
  const blob = new Blob([JSON.stringify(obj, null, 2) + '\n'], { type: 'application/json' });
  const a = document.createElement('a');
  a.href = URL.createObjectURL(blob);
  a.download = name;
  document.body.appendChild(a);
  a.click();
  a.remove();
  setTimeout(() => URL.revokeObjectURL(a.href), 1000);
}

window.BA.ui = {
  cx, Button, Badge, Dot, StatusBadge, Tier, Card, Field, Input, Select, Seg, Modal, Empty, Loading, ErrorLine,
  PageHead, Stat, Totals, ShareBar, useAsync, download,
};
