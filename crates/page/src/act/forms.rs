//! The page's form fields, for the `form` snapshot: label, kind, required, state, value and
//! options of every field, read from the live DOM (incl. open shadow roots and same-origin
//! frames), each with the ref the interactive snapshot gave it. Radios and grouped checkboxes
//! are listed under their group.

use std::collections::HashSet;
use std::fmt::Write as _;

use bagent_cdp::CdpTransport;
use bagent_core::{Ref, Result, Snapshot, SnapshotOpts};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{ACT_GROUP, Frames, js_error, release};
use crate::page::Page;
use crate::refs::RefMap;

/// Collects the fields under `scope` (CSS, `null` for the whole document) as a flat array of
/// pairs: the field, then a stand-in to act on (the label of a hidden radio or checkbox) or
/// `null`.
const COLLECT: &str = r#"(scope) => {
  const root = scope ? document.querySelector(scope) : document;
  if (scope && !root) throw new Error('no element matches scope ' + scope);
  const shown = el => el.getClientRects().length > 0 && getComputedStyle(el).visibility !== 'hidden';
  const custom = '[role=radio],[role=checkbox],[role=switch],[role=menuitemcheckbox],[role=menuitemradio]';
  const field = el => {
    const tag = el.tagName.toLowerCase();
    const role = (el.getAttribute('role') || '').toLowerCase();
    if (tag === 'input') {
      const t = (el.type || 'text').toLowerCase();
      if (['hidden', 'submit', 'button', 'reset', 'image'].includes(t)) return false;
      if (t === 'file') return true;
      if (t === 'radio' || t === 'checkbox') {
        // The custom widget around it is the field.
        if (el.parentElement && el.parentElement.closest(custom)) return false;
        const l = (el.labels && el.labels[0]) || el.closest('label') || el.parentElement;
        return shown(el) || (!!l && shown(l));
      }
      return shown(el);
    }
    if (tag === 'textarea' || tag === 'select') return shown(el);
    if (['textbox', 'searchbox', 'combobox', 'listbox', 'radio', 'checkbox', 'switch', 'slider',
         'spinbutton'].includes(role)) {
      // A combobox wrapping its text input is listed as that input.
      if (role === 'combobox' && el.querySelector('input,textarea,[contenteditable],[role=textbox]')) return false;
      // A combobox's popup is its options, not another field.
      if (role === 'listbox' && el.closest('[role=combobox]')) return false;
      if (role === 'listbox' && el.id) {
        const id = CSS.escape(el.id);
        if (el.getRootNode().querySelector(`[aria-controls~="${id}"],[aria-owns~="${id}"]`)) return false;
      }
      return shown(el);
    }
    if (el.isContentEditable && el.hasAttribute('contenteditable')
        && !(el.parentElement && el.parentElement.isContentEditable)) return shown(el);
    if (el.hasAttribute('aria-pressed') && (tag === 'button' || role === 'button')) return shown(el);
    return false;
  };
  const out = [];
  const add = el => {
    let alt = null;
    if (el.tagName === 'INPUT' && (el.type === 'radio' || el.type === 'checkbox') && !shown(el))
      alt = (el.labels && el.labels[0]) || el.closest('label');
    out.push(el, alt);
  };
  const walk = n => {
    for (const el of Array.from(n.children || [])) {
      if (field(el)) add(el);
      if (el.shadowRoot) walk(el.shadowRoot);
      if (el.tagName === 'IFRAME' || el.tagName === 'FRAME') {
        let d = null;
        try { d = el.contentDocument; } catch (x) {}
        if (d) walk(d);
      }
      walk(el);
    }
  };
  if (scope && field(root)) add(root);
  walk(root);
  return out;
}"#;

/// Facts of each field in the pairs array `this` (see `COLLECT`), in order.
const FACTS: &str = r#"function() {
  const norm = s => String(s || '').replace(/\s+/g, ' ').trim();
  const clip = (s, n) => { s = norm(s); return s.length > n ? s.slice(0, n) + '…' : s; };
  const textOf = n => {
    if (!n) return '';
    const c = n.cloneNode(true);
    for (const x of c.querySelectorAll('input,select,textarea,button,[aria-hidden=true],script,style')) x.remove();
    return c.textContent;
  };
  const byIds = (el, attr) => {
    const r = el.getRootNode();
    return (el.getAttribute(attr) || '').split(/\s+/).filter(Boolean)
      .map(id => (r.getElementById ? r.getElementById(id) : document.getElementById(id))).filter(Boolean);
  };
  const named = el => {
    const ll = byIds(el, 'aria-labelledby');
    if (ll.length) return ll.map(textOf).join(' ');
    return el.getAttribute('aria-label') || '';
  };
  // The question above a field that no label names (a label whose `for` matches no element,
  // or a legend), from the nearest box around the field that holds no other field; radios
  // and checkboxes of the same name count as one field.
  const fields = 'input:not([type=hidden]),select,textarea,[role=combobox],[role=textbox],[role=radio],[role=checkbox],[role=switch]';
  const captionOf = el => {
    const mate = x => el.name && x.tagName === 'INPUT' && x.type === el.type && x.name === el.name;
    let a = el.parentElement;
    for (let i = 0; i < 5 && a; i++, a = a.parentElement) {
      if (Array.from(a.querySelectorAll(fields)).some(x => x !== el && !x.contains(el) && !el.contains(x) && !mate(x))) return '';
      const caps = Array.from(a.querySelectorAll('label,legend')).filter(c => !c.contains(el)
        && !(c.tagName === 'LABEL' && c.control) && !c.querySelector(fields)
        && (c.compareDocumentPosition(el) & Node.DOCUMENT_POSITION_FOLLOWING));
      if (caps.length) return textOf(caps[caps.length - 1]);
    }
    return '';
  };
  // What a select widget shows as chosen beside its empty input (react-select and the like),
  // leaving out its placeholder, buttons, popup and live messages.
  const hidden = 'input,select,textarea,button,script,style,label,[aria-hidden=true],[aria-live],[role=log],'
    + '[role=status],[role=listbox],[role=option],[class*=placeholder i]';
  const shownValue = el => {
    const skip = new Set(byIds(el, 'aria-describedby'));
    const text = n => Array.from(n.childNodes).map(c => c.nodeType === 3 ? c.textContent
      : c.nodeType === 1 && !skip.has(c) && !c.matches(hidden) ? text(c) : '').join(' ');
    let a = el.parentElement;
    for (let i = 0; i < 2 && a; i++, a = a.parentElement) {
      if (a.matches('label') || a.querySelector('label') || a.querySelectorAll(fields).length > 1) return '';
      const s = norm(text(a));
      if (s) return s;
    }
    return '';
  };
  const custom = el => ['radio', 'checkbox', 'switch', 'button', 'option'].includes((el.getAttribute('role') || '').toLowerCase())
    || el.tagName === 'BUTTON';
  const labelOf = el => {
    let l = named(el);
    if (!l && el.labels && el.labels.length) l = Array.from(el.labels).map(textOf).join(' ');
    if (!l && el.closest('label')) l = textOf(el.closest('label'));
    if (!l && custom(el)) l = textOf(el);
    if (!l) l = captionOf(el);
    if (!l) l = el.getAttribute('placeholder') || el.getAttribute('aria-placeholder') || el.title
      || el.getAttribute('name') || el.id || '';
    return norm(l);
  };
  const starred = s => /\*\s*:?$/.test(s);
  const unstar = s => clip(s.replace(/[\s*:]+$/, ''), 80);
  const optionsOf = list => {
    const all = Array.from(list.querySelectorAll('[role=option]'));
    return all.map(o => ({label: clip(textOf(o), 80), selected: o.getAttribute('aria-selected') === 'true'}));
  };
  const popup = el => {
    for (const a of ['aria-controls', 'aria-owns']) {
      const l = byIds(el, a).find(x => (x.getAttribute('role') || '') === 'listbox' || x.querySelector('[role=option]'));
      if (l) return l;
    }
    return null;
  };
  // Groups: radios by form and name (or their radiogroup), checkboxes by fieldset/group when
  // it holds more than one, else by a shared name.
  const groups = new Map();
  let nextGroup = 1;
  const groupOf = (el, kind) => {
    if (kind !== 'radio' && kind !== 'checkbox') return null;
    const native = el.tagName === 'INPUT';
    const scopeOf = el.form || el.getRootNode();
    const sel = kind === 'radio' ? 'input[type=radio],[role=radio]' : 'input[type=checkbox],[role=checkbox]';
    let box = el.closest(kind === 'radio' ? '[role=radiogroup],fieldset,[role=group]' : 'fieldset,[role=group]');
    if (box && box.querySelectorAll(sel).length < 2) box = null;
    let key = box;
    if (!key && native && el.name) {
      const same = Array.from(scopeOf.querySelectorAll(`input[type=${kind}]`)).filter(x => x.name === el.name);
      if (same.length > 1 || kind === 'radio') key = kind + ':' + el.name;
    }
    if (!key) return null;
    let g = groups.get(scopeOf);
    if (!g) { g = new Map(); groups.set(scopeOf, g); }
    if (!g.has(key)) {
      let label = '';
      if (box) {
        const legend = box.tagName === 'FIELDSET' && box.querySelector('legend');
        label = norm(legend ? textOf(legend) : named(box));
      }
      if (!label && native) {
        const f = el.closest('fieldset');
        const legend = f && f.querySelector('legend');
        label = norm(legend ? textOf(legend) : captionOf(el) || el.name);
      }
      g.set(key, {id: 'g' + nextGroup++, label: unstar(label), required: starred(label)
        || !!(box && box.getAttribute('aria-required') === 'true')});
    }
    return g.get(key);
  };
  const out = [];
  for (let i = 0; i < this.length; i += 2) {
    const el = this[i];
    const tag = el.tagName.toLowerCase();
    const role = (el.getAttribute('role') || '').toLowerCase();
    const t = tag === 'input' ? (el.type || 'text').toLowerCase() : '';
    let kind = 'toggle', type = '';
    if (tag === 'input') {
      if (t === 'file' || t === 'radio') kind = t;
      else if (t === 'checkbox') kind = role === 'switch' ? 'switch' : 'checkbox';
      else if (t === 'range') kind = 'slider';
      else if (el.list || role === 'combobox' || ['list', 'both'].includes(el.getAttribute('aria-autocomplete'))
               || (el.parentElement && el.parentElement.closest('[role=combobox]'))) kind = 'combobox';
      else kind = 'text';
      if (!['file', 'radio', 'checkbox', 'range', 'text'].includes(t)) type = t;
    } else if (tag === 'textarea') { kind = 'text'; type = 'textarea'; }
    else if (tag === 'select') kind = 'select';
    else if (role === 'textbox' || role === 'searchbox') kind = 'text';
    else if (role === 'combobox') kind = 'combobox';
    else if (role === 'listbox') kind = 'select';
    else if (['radio', 'checkbox', 'switch'].includes(role)) kind = role;
    else if (role === 'slider' || role === 'spinbutton') kind = 'slider';
    else if (el.isContentEditable) { kind = 'text'; type = 'rich'; }
    const raw = labelOf(el);
    const aria = a => el.getAttribute(a);
    const f = {kind, type, label: unstar(raw), required: !!el.required || aria('aria-required') === 'true' || starred(raw),
      disabled: !!el.disabled || aria('aria-disabled') === 'true',
      readonly: !!el.readOnly || aria('aria-readonly') === 'true',
      multiple: !!el.multiple || aria('aria-multiselectable') === 'true',
      invalid: aria('aria-invalid') === 'true', options: [], more: 0, accept: el.accept || '', css: ''};
    try { if (el.matches(':user-invalid')) f.invalid = true; } catch (x) {}
    const box = el.parentElement && el.parentElement.closest('[role=combobox]');
    const exp = aria('aria-expanded') || (box && box.getAttribute('aria-expanded'));
    if (exp === 'true' || exp === 'false') f.expanded = exp === 'true';
    if (kind === 'radio' || kind === 'checkbox' || kind === 'switch') {
      f.checked = tag === 'input' ? (el.indeterminate ? 'mixed' : el.checked) : (aria('aria-checked') === 'mixed' ? 'mixed' : aria('aria-checked') === 'true');
    } else if (kind === 'toggle') {
      f.pressed = aria('aria-pressed') === 'mixed' ? 'mixed' : aria('aria-pressed') === 'true';
    } else if (kind === 'file') {
      f.value = Array.from(el.files || []).map(x => x.name).join(', ');
    } else if (tag === 'select') {
      f.value = Array.from(el.selectedOptions).map(o => norm(o.label || o.text)).join(', ');
      f.options = Array.from(el.options).map(o => ({label: clip(o.label || o.text, 80), selected: o.selected}));
    } else if (t === 'password') {
      f.value = el.value ? '(set, hidden)' : '';
    } else if (tag === 'input' || tag === 'textarea') {
      f.value = clip(el.value, 200);
    } else if (kind === 'slider') {
      f.value = norm(aria('aria-valuetext') || aria('aria-valuenow') || '');
    } else if (kind === 'select') {
      f.options = optionsOf(el);
      f.value = f.options.filter(o => o.selected).map(o => o.label).join(', ');
    } else {
      f.value = clip(el.innerText || el.textContent, 200);
    }
    if (kind === 'combobox') {
      if (!f.value && tag === 'input' && !el.list) f.value = clip(shownValue(el), 200);
      const l = el.list || popup(el) || (box && popup(box));
      if (l) f.options = el.list ? Array.from(l.options).map(o => ({label: clip(o.label || o.value, 80), selected: false})) : optionsOf(l);
    }
    if (f.options.length > 50) { f.more = f.options.length - 50; f.options = f.options.slice(0, 50); }
    if (el.id) f.css = '#' + CSS.escape(el.id);
    else if (el.getAttribute('name')) f.css = tag + '[name="' + el.getAttribute('name').replace(/["\\]/g, '\\$&') + '"]';
    const g = groupOf(el, kind);
    if (g) f.group = g;
    out.push(f);
  }
  return out;
}"#;

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
struct Facts {
    kind: String,
    r#type: String,
    label: String,
    required: bool,
    disabled: bool,
    readonly: bool,
    multiple: bool,
    invalid: bool,
    expanded: Option<bool>,
    /// `true`, `false` or `"mixed"`.
    checked: Option<Value>,
    pressed: Option<Value>,
    value: Option<String>,
    options: Vec<Opt>,
    more: usize,
    accept: String,
    /// A selector to act on a field without a ref.
    css: String,
    group: Option<Group>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
struct Opt {
    label: String,
    selected: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
struct Group {
    id: String,
    label: String,
    required: bool,
}

/// A field and its ref, when the snapshot gave it (or its stand-in) one.
#[derive(Debug, Clone, PartialEq)]
struct Field {
    facts: Facts,
    r#ref: Option<Ref>,
}

/// The `form` snapshot: an interactive snapshot gives the refs, then the fields are listed.
pub(crate) async fn snapshot(
    cdp: &dyn CdpTransport,
    frames: &Frames,
    page: &mut Page,
    opts: &SnapshotOpts,
) -> Result<Snapshot> {
    let base = page
        .snapshot(&SnapshotOpts {
            interactive: true,
            scope: opts.scope.clone(),
            ..SnapshotOpts::default()
        })
        .await?;
    let mut sessions = vec![frames.top.clone()];
    // A scope is a selector of the top document.
    if opts.scope.is_none() {
        sessions.extend(frames.oopifs.keys().cloned().map(Some));
    }
    let mut fields = Vec::new();
    let mut failed = None;
    for s in &sessions {
        match collect(cdp, s.as_deref(), opts.scope.as_deref(), page.refs()).await {
            Ok(f) => fields.extend(f),
            // A frame that went away has no fields; the top document must answer.
            Err(e) if s == &frames.top => failed = Some(e),
            Err(_) => {}
        }
    }
    let sessions: Vec<_> = sessions.iter().map(Option::as_deref).collect();
    release(cdp, &sessions).await;
    if let Some(e) = failed {
        return Err(e);
    }
    let used: HashSet<Ref> = fields.iter().filter_map(|f| f.r#ref).collect();
    Ok(Snapshot {
        text: render(&fields),
        refs: base
            .refs
            .into_iter()
            .filter(|r| used.contains(&r.r#ref))
            .collect(),
        ..base
    })
}

async fn collect(
    cdp: &dyn CdpTransport,
    session: Option<&str>,
    scope: Option<&str>,
    refs: &RefMap,
) -> Result<Vec<Field>> {
    let r = cdp
        .send(
            session,
            "Runtime.evaluate",
            json!({"expression": format!("({COLLECT})({})", json!(scope)),
                   "objectGroup": ACT_GROUP}),
        )
        .await?;
    if let Some(e) = r.get("exceptionDetails") {
        return Err(js_error(e));
    }
    let Some(list) = r["result"]["objectId"].as_str() else {
        return Ok(Vec::new());
    };
    let f = cdp
        .send(
            session,
            "Runtime.callFunctionOn",
            json!({"objectId": list, "functionDeclaration": FACTS, "returnByValue": true}),
        )
        .await?;
    if let Some(e) = f.get("exceptionDetails") {
        return Err(js_error(e));
    }
    let facts: Vec<Facts> = serde_json::from_value(f["result"]["value"].clone())?;
    let props = cdp
        .send(
            session,
            "Runtime.getProperties",
            json!({"objectId": list, "ownProperties": true}),
        )
        .await?;
    // Element of each array index that holds one (a missing stand-in is `null`).
    let mut objects = vec![None; facts.len() * 2];
    for p in props["result"].as_array().into_iter().flatten() {
        let (Some(i), Some(id)) = (
            p["name"].as_str().and_then(|n| n.parse::<usize>().ok()),
            p["value"]["objectId"].as_str(),
        ) else {
            continue;
        };
        if let Some(o) = objects.get_mut(i) {
            *o = Some(id.to_string());
        }
    }
    let mut out = Vec::with_capacity(facts.len());
    for (i, facts) in facts.into_iter().enumerate() {
        let mut r#ref = None;
        for o in objects[2 * i..2 * i + 2].iter().flatten() {
            let d = cdp
                .send(session, "DOM.describeNode", json!({ "objectId": o }))
                .await?;
            r#ref = d["node"]["backendNodeId"]
                .as_i64()
                .and_then(|b| ref_for(refs, session, b));
            if r#ref.is_some() {
                break;
            }
        }
        out.push(Field { facts, r#ref });
    }
    Ok(out)
}

/// The live ref of the node `backend` in `session`'s documents.
fn ref_for(refs: &RefMap, session: Option<&str>, backend: i64) -> Option<Ref> {
    refs.entries()
        .into_iter()
        .find(|(_, e)| {
            e.backend_node_id == Some(backend)
                && e.document
                    .as_ref()
                    .is_none_or(|(s, _)| s.as_deref() == session)
        })
        .map(|(r, _)| r)
}

fn render(fields: &[Field]) -> String {
    if fields.is_empty() {
        return "no form fields\n".into();
    }
    let mut out = String::new();
    let mut listed = HashSet::new();
    for (i, f) in fields.iter().enumerate() {
        let Some(g) = &f.facts.group else {
            line(&mut out, f);
            continue;
        };
        if !listed.insert(&g.id) {
            continue;
        }
        // Members are listed together, wherever they sit on the page.
        let members: Vec<_> = fields[i..]
            .iter()
            .filter(|m| m.facts.group.as_ref().map(|x| &x.id) == Some(&g.id))
            .collect();
        let _ = write!(out, "- {} group {:?}", f.facts.kind, g.label);
        if g.required || members.iter().any(|m| m.facts.required) {
            out.push_str(" required");
        }
        out.push_str(":\n");
        for m in members {
            out.push_str("  ");
            line(&mut out, m);
        }
    }
    out
}

/// `- kind "Label" [ref=eN] flags: value`, then its options.
fn line(out: &mut String, f: &Field) {
    let x = &f.facts;
    let _ = write!(out, "- {} {:?}", x.kind, x.label);
    match (f.r#ref, x.css.is_empty()) {
        (Some(r), _) => {
            let _ = write!(out, " [ref=e{}]", r.0);
        }
        (None, false) => {
            let _ = write!(out, " [css={}]", x.css);
        }
        (None, true) => {}
    }
    let mut flags = Vec::new();
    if !x.r#type.is_empty() {
        flags.push(format!("type={}", x.r#type));
    }
    let state = |v: &Value, on: &'static str, off: &'static str| match v {
        Value::Bool(true) => on.to_string(),
        Value::String(s) => s.clone(),
        _ => off.to_string(),
    };
    if let Some(c) = &x.checked {
        flags.push(state(c, "checked", "unchecked"));
    }
    if let Some(p) = &x.pressed {
        flags.push(state(p, "pressed", "not pressed"));
    }
    for (on, name) in [
        (x.required && x.group.is_none(), "required"),
        (x.multiple, "multiple"),
        (x.disabled, "disabled"),
        (x.readonly, "readonly"),
        (x.invalid, "invalid"),
    ] {
        if on {
            flags.push(name.into());
        }
    }
    if let Some(e) = x.expanded {
        flags.push(format!("expanded={e}"));
    }
    if !x.accept.is_empty() {
        flags.push(format!("accept={}", x.accept));
    }
    for f in flags {
        out.push(' ');
        out.push_str(&f);
    }
    if let Some(v) = x.value.as_deref().filter(|v| !v.is_empty()) {
        out.push_str(": ");
        out.push_str(v);
    }
    out.push('\n');
    if !x.options.is_empty() {
        let opts: Vec<String> = x
            .options
            .iter()
            .map(|o| {
                if o.selected {
                    format!("{:?} (selected)", o.label)
                } else {
                    format!("{:?}", o.label)
                }
            })
            .collect();
        let more = if x.more > 0 {
            format!(", +{} more", x.more)
        } else {
            String::new()
        };
        let indent = if x.group.is_some() { "    " } else { "  " };
        let _ = writeln!(out, "{indent}options: {}{more}", opts.join(", "));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::act::fake::Fake;

    fn facts(v: Value) -> Facts {
        serde_json::from_value(v).unwrap()
    }

    fn field(v: Value, r: Option<u32>) -> Field {
        Field {
            facts: facts(v),
            r#ref: r.map(Ref),
        }
    }

    #[test]
    fn renders_each_kind_with_state_options_and_refs() {
        let g = json!({"id": "g1", "label": "Size", "required": true});
        let fields = vec![
            field(
                json!({"kind": "text", "type": "email", "label": "Email", "required": true,
                       "value": "a@b.test"}),
                Some(2),
            ),
            field(
                json!({"kind": "select", "label": "Country", "value": "Canada",
                       "options": [{"label": "United States"}, {"label": "Canada", "selected": true}],
                       "more": 3}),
                Some(3),
            ),
            field(
                json!({"kind": "radio", "label": "Small", "checked": true, "group": g}),
                Some(4),
            ),
            field(
                json!({"kind": "checkbox", "label": "Terms", "checked": "mixed"}),
                Some(9),
            ),
            field(
                json!({"kind": "radio", "label": "Large", "checked": false, "group": g}),
                Some(5),
            ),
            field(
                json!({"kind": "file", "label": "Resume", "accept": ".pdf", "multiple": true,
                       "css": "#cv", "value": ""}),
                None,
            ),
            field(
                json!({"kind": "toggle", "label": "Bold", "pressed": false}),
                Some(7),
            ),
            field(
                json!({"kind": "combobox", "label": "City", "expanded": true, "value": "Ma",
                       "options": [{"label": "Madrid"}, {"label": "Malaga"}]}),
                Some(8),
            ),
        ];
        assert_eq!(
            render(&fields),
            "- text \"Email\" [ref=e2] type=email required: a@b.test\n\
             - select \"Country\" [ref=e3]: Canada\n\
             \x20 options: \"United States\", \"Canada\" (selected), +3 more\n\
             - radio group \"Size\" required:\n\
             \x20 - radio \"Small\" [ref=e4] checked\n\
             \x20 - radio \"Large\" [ref=e5] unchecked\n\
             - checkbox \"Terms\" [ref=e9] mixed\n\
             - file \"Resume\" [css=#cv] multiple accept=.pdf\n\
             - toggle \"Bold\" [ref=e7] not pressed\n\
             - combobox \"City\" [ref=e8] expanded=true: Ma\n\
             \x20 options: \"Madrid\", \"Malaga\"\n"
        );
        assert_eq!(render(&[]), "no form fields\n");
    }

    #[tokio::test]
    async fn maps_each_field_or_its_stand_in_to_a_ref() {
        // Field 0 has a ref; field 1 is a hidden checkbox whose label (node 21) has one.
        let mut refs = RefMap::new();
        let known = refs.observe_document(Some("S"), None, Some("S"), Some("L"));
        for (bid, r) in [(10, 1), (21, 2)] {
            assert_eq!(refs.allocate(Some("S"), None, Some(bid), known), Ref(r));
            refs.insert(
                Ref(r),
                crate::refs::RefEntry {
                    backend_node_id: Some(bid),
                    role: "x".into(),
                    name: String::new(),
                    nth: None,
                    frame_id: None,
                    document: None,
                },
                Some("S"),
                None,
            );
        }
        let p = Fake::new(|_, m, params| match m {
            "Runtime.evaluate" => Ok(json!({"result": {"objectId": "list"}})),
            "Runtime.callFunctionOn" => Ok(json!({"result": {"value": [
                {"kind": "text", "label": "Name"},
                {"kind": "checkbox", "label": "News", "checked": false}
            ]}})),
            "Runtime.getProperties" => Ok(json!({"result": [
                {"name": "0", "value": {"objectId": "o0"}},
                {"name": "1", "value": {"type": "object", "subtype": "null"}},
                {"name": "2", "value": {"objectId": "o2"}},
                {"name": "3", "value": {"objectId": "o3"}},
                {"name": "length", "value": {"value": 4}}
            ]})),
            "DOM.describeNode" => Ok(json!({"node": {"backendNodeId":
                match params["objectId"].as_str() { Some("o0") => 10, Some("o2") => 20, _ => 21 }}})),
            _ => Ok(json!({})),
        });
        let f = collect(&p, Some("S"), Some("form#apply"), &refs)
            .await
            .unwrap();
        assert_eq!(
            f.iter().map(|f| f.r#ref).collect::<Vec<_>>(),
            [Some(Ref(1)), Some(Ref(2))]
        );
        let (_, e) = &p.calls("Runtime.evaluate")[0];
        assert!(
            e["expression"]
                .as_str()
                .unwrap()
                .ends_with(r#"("form#apply")"#)
        );
        // Another session's node with the same backend id is not this ref.
        assert_eq!(ref_for(&refs, Some("OTHER"), 10), None);
    }
}
