//! Form controls: fill, type, select, check and file upload.

use std::path::PathBuf;
use std::time::Duration;

use bagent_cdp::{CdpTransport, wait_for_event};
use bagent_core::{Error, FILES_NOT_ATTACHED, Result, upload_file};
use serde_json::{Value, json};

use super::{ACT_GROUP, Frames, call, call_node, click, described, keys};
use crate::resolve::ResolvedNode;

/// Sets an input/textarea value through the prototype setter, so frameworks that wrap the
/// instance `value` property (React's value tracker) still see a change, then fires
/// input + change. Returns "editable" for contenteditable elements, which take real input.
const FILL_JS: &str = r#"function(value) {
    const el = this, win = el.ownerDocument.defaultView;
    if (el.isContentEditable) return 'editable';
    const isArea = el instanceof win.HTMLTextAreaElement;
    if (!isArea && !(el instanceof win.HTMLInputElement)) {
        if (el instanceof win.HTMLSelectElement) throw new Error('element is a <select>; use select');
        throw new Error('element is not fillable: <' + el.tagName.toLowerCase() + '>; target an input, textarea or contenteditable');
    }
    const use = {checkbox: 'check', radio: 'check', file: 'upload', submit: 'click', button: 'click',
                 reset: 'click', image: 'click', hidden: null}[el.type];
    if (!isArea && use !== undefined)
        throw new Error('input type=' + el.type + ' is not fillable' + (use ? '; use ' + use : ''));
    if (el.disabled) throw new Error('element is disabled');
    if (el.readOnly) throw new Error('element is read-only');
    el.focus();
    const proto = isArea ? win.HTMLTextAreaElement.prototype : win.HTMLInputElement.prototype;
    Object.getOwnPropertyDescriptor(proto, 'value').set.call(el, value);
    if (el.value !== value && value !== '')
        throw new Error('input type=' + el.type + ' rejected the value');
    el.dispatchEvent(new win.InputEvent('input', {bubbles: true, inputType: 'insertReplacementText', data: value}));
    el.dispatchEvent(new win.Event('change', {bubbles: true}));
    return 'done';
}"#;

/// Selects all content of a contenteditable element.
const SELECT_CONTENTS_JS: &str = r#"function() {
    this.focus();
    const sel = this.ownerDocument.getSelection(), r = this.ownerDocument.createRange();
    r.selectNodeContents(this);
    sel.removeAllRanges();
    sel.addRange(r);
}"#;

/// Focuses the element and puts the caret at its end. Returns whether it holds focus in a
/// focused document (programmatic focus inside a cross-site frame may not move page focus).
const FOCUS_END_JS: &str = r#"function(focus) {
    const el = this, doc = el.ownerDocument;
    if (el.disabled) throw new Error('element is disabled');
    if (el.readOnly) throw new Error('element is read-only');
    if (focus) el.focus();
    if (el.isContentEditable) {
        const sel = doc.getSelection(), r = doc.createRange();
        r.selectNodeContents(el);
        r.collapse(false);
        sel.removeAllRanges();
        sel.addRange(r);
    } else {
        try { const n = el.value.length; el.setSelectionRange(n, n); } catch (e) {}
    }
    let a = doc.activeElement;
    while (a && a.shadowRoot && a.shadowRoot.activeElement) a = a.shadowRoot.activeElement;
    return doc.hasFocus() && (a === el || el.contains(a));
}"#;

const SELECT_JS: &str = r#"function(values) {
    const el = this, win = el.ownerDocument.defaultView;
    if (!(el instanceof win.HTMLSelectElement))
        throw new Error('element is not a <select> but <' + el.tagName.toLowerCase() +
            (el.getAttribute('role') ? ' role=' + el.getAttribute('role') : '') +
            '>; click it, then click the option');
    if (el.disabled) throw new Error('element is disabled');
    if (!el.multiple && values.length !== 1)
        throw new Error('this <select> takes exactly one value, got ' + values.length);
    const norm = (s) => s.replace(/\s+/g, ' ').trim().toLowerCase();
    const opts = Array.from(el.options);
    const picked = values.map((v) => opts.find((o) => o.value === v) ||
        opts.find((o) => norm(o.label) === norm(v)));
    const missing = values.find((v, i) => !picked[i]);
    if (missing !== undefined)
        throw new Error('no option ' + JSON.stringify(missing) + '; options: ' +
            opts.slice(0, 20).map((o) => JSON.stringify(o.label.trim())).join(', '));
    const off = picked.find((o) => o.disabled);
    if (off) throw new Error('option ' + JSON.stringify(off.label.trim()) + ' is disabled');
    for (const o of opts) o.selected = picked.includes(o);
    el.dispatchEvent(new win.Event('input', {bubbles: true}));
    el.dispatchEvent(new win.Event('change', {bubbles: true}));
    return picked.map((o) => o.value);
}"#;

/// `{kind, checked, disabled}` of a checkbox/radio input or an ARIA checkable, or null.
const CHECK_STATE_JS: &str = r#"function() {
    const el = this, win = el.ownerDocument.defaultView;
    const input = (n) => n instanceof win.HTMLInputElement && (n.type === 'checkbox' || n.type === 'radio') ? n : null;
    const i = input(el) || input(el.control) ||
        (el.querySelector && input(el.querySelector('input[type=checkbox], input[type=radio]')));
    if (i) return {kind: i.type, checked: i.checked, disabled: i.disabled};
    const role = el.getAttribute('role');
    if (['checkbox', 'switch', 'radio', 'menuitemcheckbox', 'menuitemradio'].includes(role))
        return {kind: role, checked: el.getAttribute('aria-checked') === 'true',
                disabled: el.getAttribute('aria-disabled') === 'true'};
    return null;
}"#;

/// The first label of a checkbox/radio input (for inputs hidden behind a styled label).
const LABEL_JS: &str = "function() { return (this.labels && this.labels[0]) || null; }";

/// The file input behind the element: itself, its label's control, or a descendant.
const FILE_INPUT_JS: &str = r#"function() {
    const win = this.ownerDocument.defaultView;
    const f = (n) => n instanceof win.HTMLInputElement && n.type === 'file' ? n : null;
    return f(this) || f(this.control) || (this.querySelector && this.querySelector('input[type=file]')) || null;
}"#;

/// Before setting files: records how many files the input held when its `change` fired, in the
/// capture phase on the window (before the page's handlers, which may clear the input) and on
/// the input itself (a `change` inside a shadow root never reaches the window).
const ARM_FILES_JS: &str = r#"function() {
    const el = this, win = el.ownerDocument.defaultView;
    const seen = (e) => {
        if (e.target !== el) return;
        el.__bagentHeld = Math.max(el.__bagentHeld || 0, el.files ? el.files.length : 0);
    };
    if (el.__bagentDisarm) el.__bagentDisarm();
    delete el.__bagentHeld;
    win.addEventListener('change', seen, true);
    el.addEventListener('change', seen, true);
    el.__bagentDisarm = () => {
        win.removeEventListener('change', seen, true);
        el.removeEventListener('change', seen, true);
        delete el.__bagentDisarm;
    };
}"#;

/// After setting files: how many the input took, as seen at its `change`, else as it holds now.
const FILE_COUNT_JS: &str = r#"function() {
    const now = this.files ? this.files.length : 0;
    const held = this.__bagentHeld;
    if (this.__bagentDisarm) this.__bagentDisarm();
    delete this.__bagentHeld;
    return Math.max(now, held || 0);
}"#;

/// Replaces the element's value: inputs and textareas via the native setter plus
/// input/change events; contenteditable by selecting its content and inserting text.
pub async fn fill(
    cdp: &dyn CdpTransport,
    frames: &Frames,
    node: &ResolvedNode,
    value: &str,
) -> Result<()> {
    let r = call(cdp, node, FILL_JS, json!([{ "value": value }])).await?;
    if r == "editable" {
        call(cdp, node, SELECT_CONTENTS_JS, json!([])).await?;
        if value.is_empty() {
            keys::press(cdp, frames.top.as_deref(), "Delete").await?;
        } else {
            cdp.send(
                frames.top.as_deref(),
                "Input.insertText",
                json!({ "text": value }),
            )
            .await?;
        }
    }
    Ok(())
}

/// Types `text` at the end of the element's content with keyboard events. Focuses by script
/// first and falls back to a real click when that doesn't give the element page focus.
pub async fn type_into(
    cdp: &dyn CdpTransport,
    frames: &Frames,
    node: &ResolvedNode,
    text: &str,
) -> Result<()> {
    let focused = call(cdp, node, FOCUS_END_JS, json!([{ "value": true }])).await?;
    if focused != Value::Bool(true) {
        click(cdp, frames, node).await?;
        let focused = call(cdp, node, FOCUS_END_JS, json!([{ "value": false }])).await?;
        if focused != Value::Bool(true) {
            return Err(Error::Other(
                "element did not take keyboard focus; target an input, textarea or contenteditable"
                    .into(),
            ));
        }
    }
    keys::type_text(cdp, frames.top.as_deref(), text).await
}

/// Selects options of a native `<select>` by value or visible label.
pub async fn select(cdp: &dyn CdpTransport, node: &ResolvedNode, values: &[String]) -> Result<()> {
    call(cdp, node, SELECT_JS, json!([{ "value": values }])).await?;
    Ok(())
}

/// Sets a checkbox, radio or switch to `checked` by clicking it (or its label when the input
/// itself is hidden); a no-op when it already is. Verifies the new state.
pub async fn check(
    cdp: &dyn CdpTransport,
    frames: &Frames,
    node: &ResolvedNode,
    checked: bool,
) -> Result<()> {
    let state = call(cdp, node, CHECK_STATE_JS, json!([])).await?;
    if state.is_null() {
        return Err(Error::Other(
            "element is not a checkbox, radio or switch; use click".into(),
        ));
    }
    if state["disabled"] == true {
        return Err(Error::Other("element is disabled".into()));
    }
    if state["checked"] == checked {
        return Ok(());
    }
    let kind = state["kind"].as_str().unwrap_or_default();
    if !checked && kind.ends_with("radio") {
        return Err(Error::Other(
            "a radio button can't be unchecked; check another option instead".into(),
        ));
    }
    if let Err(e) = click(cdp, frames, node).await {
        // A hidden input styled through its label: click the label instead.
        match call_node(cdp, node, LABEL_JS).await? {
            Some(label) => click(cdp, frames, &label).await?,
            None => return Err(e),
        }
    }
    let now = call(cdp, node, CHECK_STATE_JS, json!([])).await?;
    if now["checked"] != checked {
        return Err(Error::Other(format!(
            "clicking the {kind} did not change it to checked={checked}; the page may handle it differently"
        )));
    }
    Ok(())
}

/// Puts local files into a file input (the element, its label's control, or a descendant).
/// Every file must resolve to a path inside one of `allowed`. An input left with fewer files
/// than given is an error (`FILES_NOT_ATTACHED`), never a silent success.
pub async fn upload(
    cdp: &dyn CdpTransport,
    frames: &Frames,
    node: &ResolvedNode,
    paths: &[String],
    allowed: &[PathBuf],
) -> Result<()> {
    // Nothing reaches the page before the files are set: every failure until then is
    // `Refused`, so the guard reports that nothing ran, even after an approval.
    let refuse = |e: Error| match e {
        Error::Refused(_) => e,
        e => Error::Refused(e.to_string()),
    };
    if paths.is_empty() {
        return Err(Error::Refused("upload needs at least one file path".into()));
    }
    let mut files = Vec::with_capacity(paths.len());
    for p in paths {
        files.push(
            upload_file(p, allowed)
                .map_err(refuse)?
                .to_string_lossy()
                .into_owned(),
        );
    }
    let input = match call_node(cdp, node, FILE_INPUT_JS).await.map_err(refuse)? {
        Some(input) => input,
        // A styled button or a drop area: the input it opens may be hidden or not in the
        // page at all, so catch the file picker the click opens.
        None => chooser_input(cdp, frames, node).await.map_err(refuse)?,
    };
    if files.len() > 1 {
        let multiple = call(
            cdp,
            &input,
            "function() { return this.multiple; }",
            json!([]),
        )
        .await?;
        if multiple != Value::Bool(true) {
            return Err(Error::Refused(format!(
                "the file input takes one file, got {}",
                files.len()
            )));
        }
    }
    call(cdp, &input, ARM_FILES_JS, json!([])).await?;
    cdp.send(
        input.session.as_deref(),
        "DOM.setFileInputFiles",
        json!({"files": files, "backendNodeId": input.backend_node_id}),
    )
    .await?;
    let held = call(cdp, &input, FILE_COUNT_JS, json!([])).await?;
    let held = held.as_u64().unwrap_or(0) as usize;
    // Nothing landed, so nothing went out: the guard passes this through even after an
    // approval, and the action may run again once the user fixes the cause.
    if held < files.len() {
        return Err(Error::Refused(format!(
            "{FILES_NOT_ATTACHED} ({held} of {} attached)",
            files.len()
        )));
    }
    Ok(())
}

/// How long a click may take to open the file picker.
const CHOOSER_WAIT: Duration = Duration::from_secs(3);

/// Clicks `node` with Chrome's file picker intercepted and returns the file input the picker
/// was opened for.
async fn chooser_input(
    cdp: &dyn CdpTransport,
    frames: &Frames,
    node: &ResolvedNode,
) -> Result<ResolvedNode> {
    let top = frames.top.as_deref();
    let mut events = cdp.events();
    let intercept = |on: bool| {
        cdp.send(
            top,
            "Page.setInterceptFileChooserDialog",
            json!({ "enabled": on }),
        )
    };
    intercept(true).await?;
    let opened = match click(cdp, frames, node).await {
        Ok(()) => wait_for_event(&mut events, CHOOSER_WAIT, |e| {
            e.method == "Page.fileChooserOpened"
        })
        .await
        .map_err(|_| {
            Error::Refused(
                "not a file input, and clicking it opened no file picker; target the \
                 <input type=file> or the button that opens the picker"
                    .into(),
            )
        }),
        Err(e) => Err(e),
    };
    let _ = intercept(false).await;
    let opened = opened?;
    let session = opened.session_id.as_deref();
    let obj = cdp
        .send(
            session,
            "DOM.resolveNode",
            json!({"backendNodeId": opened.params["backendNodeId"], "objectGroup": ACT_GROUP}),
        )
        .await?;
    let id = obj["object"]["objectId"]
        .as_str()
        .ok_or_else(|| Error::Refused("the file picker's input is gone".into()))?;
    described(cdp, session, id).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::act::fake::Fake;
    use std::sync::Mutex;

    fn node() -> ResolvedNode {
        ResolvedNode {
            session: Some("S".into()),
            backend_node_id: 5,
            object_id: "obj5".into(),
        }
    }

    fn thrown(msg: &str) -> Value {
        json!({"exceptionDetails": {"text": "Uncaught", "exception": {"description": format!("Error: {msg}\n    at <anonymous>:1:1")}}})
    }

    #[tokio::test]
    async fn js_errors_surface_without_stack() {
        let f = Fake::new(|_, _, _| Ok(thrown("element is a <select>; use select")));
        let e = fill(&f, &Frames::new(Some("T")), &node(), "x")
            .await
            .unwrap_err()
            .to_string();
        assert_eq!(e, "element is a <select>; use select");
    }

    #[tokio::test]
    async fn fill_input_passes_value_and_sends_no_keys() {
        let f = Fake::new(|_, _, _| Ok(json!({"result": {"value": "done"}})));
        fill(&f, &Frames::new(Some("T")), &node(), "Ada")
            .await
            .unwrap();
        let c = f.calls("Runtime.callFunctionOn");
        assert_eq!(c.len(), 1);
        assert_eq!(c[0].1["arguments"], json!([{"value": "Ada"}]));
        assert!(f.calls("Input.insertText").is_empty());
    }

    #[tokio::test]
    async fn fill_contenteditable_selects_then_inserts_on_top() {
        let f = Fake::new(|_, _, p| {
            Ok(if p["functionDeclaration"].as_str() == Some(FILL_JS) {
                json!({"result": {"value": "editable"}})
            } else {
                json!({"result": {}})
            })
        });
        fill(&f, &Frames::new(Some("T")), &node(), "Hello")
            .await
            .unwrap();
        let ins = f.calls("Input.insertText");
        assert_eq!(ins, vec![(Some("T".to_string()), json!({"text": "Hello"}))]);
    }

    #[tokio::test]
    async fn check_is_noop_when_already_in_state() {
        let f = Fake::new(|_, _, _| {
            Ok(
                json!({"result": {"value": {"kind": "checkbox", "checked": true, "disabled": false}}}),
            )
        });
        check(&f, &Frames::new(Some("T")), &node(), true)
            .await
            .unwrap();
        assert!(f.calls("Input.dispatchMouseEvent").is_empty());
    }

    #[tokio::test]
    async fn radio_cannot_be_unchecked() {
        let f = Fake::new(|_, _, _| {
            Ok(json!({"result": {"value": {"kind": "radio", "checked": true, "disabled": false}}}))
        });
        let e = check(&f, &Frames::new(Some("T")), &node(), false)
            .await
            .unwrap_err();
        assert!(e.to_string().contains("can't be unchecked"));
    }

    #[tokio::test]
    async fn check_clicks_and_verifies() {
        let clicked = Mutex::new(false);
        let f = Fake::new(move |_, m, _| match m {
            "DOM.getContentQuads" => Ok(json!({"quads": [[0, 0, 10, 0, 10, 10, 0, 10]]})),
            "DOM.getNodeForLocation" => Ok(json!({"backendNodeId": 5})),
            "Input.dispatchMouseEvent" => {
                *clicked.lock().unwrap() = true;
                Ok(json!({}))
            }
            "Runtime.callFunctionOn" => {
                let c = *clicked.lock().unwrap();
                Ok(
                    json!({"result": {"value": {"kind": "checkbox", "checked": c, "disabled": false}}}),
                )
            }
            _ => Ok(json!({})),
        });
        check(&f, &Frames::new(Some("S")), &node(), true)
            .await
            .unwrap();
        assert_eq!(f.calls("Input.dispatchMouseEvent").len(), 3);
    }

    /// A fresh directory under the temp dir, removed by the caller.
    fn temp_dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("bagent-upload-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// A page whose file input holds `held` files after `DOM.setFileInputFiles`.
    fn input_page_holding(held: u64) -> Fake {
        Fake::new(move |_, m, p| match m {
            "Runtime.callFunctionOn" if p["functionDeclaration"] == FILE_COUNT_JS => {
                Ok(json!({"result": {"value": held}}))
            }
            "Runtime.callFunctionOn" => Ok(json!({"result": {"objectId": "input1"}})),
            "DOM.describeNode" => Ok(json!({"node": {"backendNodeId": 42}})),
            _ => Ok(json!({})),
        })
    }

    fn input_page() -> Fake {
        Fake::new(|_, m, _| match m {
            "Runtime.callFunctionOn" => Ok(json!({"result": {"objectId": "input1"}})),
            "DOM.describeNode" => Ok(json!({"node": {"backendNodeId": 42}})),
            _ => Ok(json!({})),
        })
    }

    #[tokio::test]
    async fn upload_rejects_missing_files_before_touching_the_page() {
        let dir = temp_dir("missing");
        let f = Fake::new(|_, _, _| Ok(json!({})));
        let missing = dir.join("file.pdf").to_string_lossy().into_owned();
        let e = upload(
            &f,
            &Frames::new(Some("T")),
            &node(),
            &[missing],
            std::slice::from_ref(&dir),
        )
        .await
        .unwrap_err();
        assert!(matches!(e, Error::Refused(_)), "nothing was sent: {e}");
        let e = e.to_string();
        assert!(e.contains("\"file.pdf\""), "{e}");
        assert!(!e.contains(&*dir.to_string_lossy()), "no full path: {e}");
        assert!(f.log.lock().unwrap().is_empty());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn upload_sets_files_on_the_found_input() {
        let dir = temp_dir("ok");
        let file = dir.join("cv.txt");
        std::fs::write(&file, "x").unwrap();
        let f = input_page_holding(1);
        upload(
            &f,
            &Frames::new(Some("T")),
            &node(),
            &[file.to_string_lossy().into()],
            std::slice::from_ref(&dir),
        )
        .await
        .unwrap();
        let set = f.calls("DOM.setFileInputFiles");
        assert_eq!(set[0].1["backendNodeId"], 42);
        assert!(set[0].1["files"][0].as_str().unwrap().ends_with("cv.txt"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn an_upload_the_input_did_not_take_is_an_error() {
        let dir = temp_dir("dropped");
        let file = dir.join("cv.txt");
        std::fs::write(&file, "x").unwrap();
        let f = input_page_holding(0);
        let e = upload(
            &f,
            &Frames::new(Some("T")),
            &node(),
            &[file.to_string_lossy().into()],
            std::slice::from_ref(&dir),
        )
        .await
        .unwrap_err()
        .to_string();
        assert!(e.starts_with(FILES_NOT_ATTACHED), "{e}");
        assert!(e.contains("0 of 1"), "{e}");
        assert_eq!(f.calls("DOM.setFileInputFiles").len(), 1);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn upload_is_disabled_without_allowed_dirs() {
        let dir = temp_dir("none");
        let file = dir.join("cv.txt");
        std::fs::write(&file, "x").unwrap();
        let f = input_page();
        let e = upload(
            &f,
            &Frames::new(Some("T")),
            &node(),
            &[file.to_string_lossy().into()],
            &[],
        )
        .await
        .unwrap_err();
        assert!(e.to_string().contains("no upload directories"), "{e}");
        assert!(f.log.lock().unwrap().is_empty());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn upload_rejects_files_outside_and_symlink_escapes() {
        let root = temp_dir("escape");
        let (allowed, secret_dir) = (root.join("uploads"), root.join("secret"));
        std::fs::create_dir_all(&allowed).unwrap();
        std::fs::create_dir_all(&secret_dir).unwrap();
        let secret = secret_dir.join("id_rsa");
        std::fs::write(&secret, "k").unwrap();
        let link = allowed.join("cv.pdf");
        std::os::unix::fs::symlink(&secret, &link).unwrap();
        let dotdot = allowed.join("../secret/id_rsa");
        let f = input_page();
        for p in [&secret, &link, &dotdot] {
            let e = upload(
                &f,
                &Frames::new(Some("T")),
                &node(),
                &[p.to_string_lossy().into()],
                std::slice::from_ref(&allowed),
            )
            .await
            .unwrap_err()
            .to_string();
            assert!(e.contains("outside the allowed upload directories"), "{e}");
            assert!(!e.contains(&*root.to_string_lossy()), "no full path: {e}");
        }
        assert!(f.log.lock().unwrap().is_empty());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn fill_rejection_does_not_echo_the_value() {
        assert!(!FILL_JS.contains("rejected the value ' + JSON.stringify(value)"));
        assert!(FILL_JS.contains("rejected the value'"));
    }
}
