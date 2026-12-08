//! Reads everything a snapshot needs from Chrome into a `Capture`: AX trees per frame with
//! loaders before/after, the cursor-interactive scan, hints, scope ids and child iframes.
//!
//! Ported from agent-browser (Apache-2.0, https://github.com/vercel-labs/agent-browser,
//! `cli/src/native/snapshot.rs`: take_snapshot_inner, scan_cursor_interactive_elements,
//! resolve_selector_backend_ids, resolve_iframe_frame, HINT_FUNCTION). Changed: results are
//! collected into a serializable `Capture` instead of rendered inline.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use bagent_cdp::CdpTransport;
use bagent_core::{Error, Result};
use futures_util::future::join_all;
use serde_json::{Value, json};

use crate::ax::parse_full_tree;
use crate::snapshot::{
    Capture, ChildFrame, CursorInfo, FrameCapture, MAX_IFRAME_DEPTH, drop_natively_interactive,
    hint_candidates, iframe_nodes,
};

const SCOPE_GROUP: &str = "bagent-snapshot-scope";
const CURSOR_GROUP: &str = "bagent-cursor-scan";

/// Describes a control from its icon, image file, stable attribute, nearest row, where it is
/// in the window (`at:top-right`) and the text beside it (`by:`), for icon buttons that carry
/// no name, class or title.
const HINT_FUNCTION: &str = r#"function() {
    const tail = (s, sep) => (s || '').split(sep).pop();
    const use = this.querySelector('svg use');
    const svg = this.querySelector('svg[id], svg[data-icon]');
    const mark = this.querySelector('svg[class], i[class]');
    const img = this.querySelector('img[src]:not([src^="data:"])');
    const icon = use ? tail(use.getAttribute('href') || use.getAttribute('xlink:href'), '#')
        : svg ? svg.id || svg.dataset.icon
        : mark ? mark.getAttribute('class').split(/\s+/).filter((c) => /^(lucide|fa|bi|mdi|ri|ti|icon)-/.test(c)).join(' ')
        : '';
    const file = img ? tail(img.getAttribute('src').split(/[?#]/)[0], '/').replace(/\.\w+$/, '') : '';
    const key = ['data-testid', 'name', 'id'].find((k) => /^(?!.*\d{3})[a-z][\w-]*$/i.test(this.getAttribute(k) || ''));
    const row = this.closest('tr, li, article, [role=row], [role=listitem]');
    const near = row ? row.innerText.replace(this.innerText, '').replace(/\s+/g, ' ').trim() : '';
    const text = (n) => (n && n.innerText || '').replace(/\s+/g, ' ').trim();
    let by = '';
    for (let el = this, d = 0; el && !by && !near && d < 3; el = el.parentElement, d++) {
        by = text(el.previousElementSibling) || text(el.nextElementSibling);
    }
    const r = this.getBoundingClientRect(), w = innerWidth, h = innerHeight;
    const cx = r.left + r.width / 2, cy = r.top + r.height / 2;
    const at = r.right <= 0 || r.left >= w ? ''
        : (cy < 0 ? 'above' : cy < h / 3 ? 'top' : cy < 2 * h / 3 ? 'middle' : cy < h ? 'bottom' : 'below')
          + '-' + (cx < w / 3 ? 'left' : cx < 2 * w / 3 ? 'center' : 'right');
    return [icon && 'icon:' + icon, file && 'img:' + file, key && key + ':' + this.getAttribute(key), near && 'in:' + near,
            at && 'at:' + at, by && 'by:' + by]
        .filter(Boolean).map((s) => s.slice(0, 48)).join('; ');
}"#;

/// Walks the document and open shadow roots for elements with cursor:pointer, onclick,
/// tabindex or contenteditable and no interactive role. Returns `{infos, els}`.
const CURSOR_SCAN_JS: &str = r#"
(function() {
    var infos = [];
    var els = [];
    var result = { infos: infos, els: els };
    if (!document.body) return result;
    var interactiveRoles = {
        'button':1, 'link':1, 'textbox':1, 'checkbox':1, 'radio':1, 'combobox':1, 'listbox':1,
        'menuitem':1, 'menuitemcheckbox':1, 'menuitemradio':1, 'option':1, 'searchbox':1,
        'slider':1, 'spinbutton':1, 'switch':1, 'tab':1, 'treeitem':1
    };
    var interactiveTags = {
        'a':1, 'button':1, 'input':1, 'select':1, 'textarea':1, 'details':1, 'summary':1
    };
    function hasInteractiveImplicitRole(el, tagName) {
        if (tagName === 'a') return el.hasAttribute('href');
        if (tagName === 'input') return el.type !== 'hidden';
        return tagName === 'button' || tagName === 'select' || tagName === 'textarea';
    }
    var interactiveDescendant =
        'a[href], button, input:not([type="hidden"]), select, textarea, summary, ' +
        '[role="button"], [role="link"], [role="checkbox"], [role="radio"], [role="tab"], ' +
        '[role="menuitem"], [role="switch"], [role="textbox"], [role="combobox"]';
    function isVisible(el) {
        if (el.closest('[hidden], [aria-hidden="true"]')) return false;
        var style = getComputedStyle(el);
        if (style.display === 'none' || style.visibility === 'hidden') return false;
        var rect;
        if (style.display === 'contents') {
            var range = document.createRange();
            range.selectNodeContents(el);
            rect = range.getBoundingClientRect();
        } else {
            rect = el.getBoundingClientRect();
        }
        return rect.width > 0 && rect.height > 0;
    }
    function hasVisibleControl(el) {
        var found = el.querySelectorAll(interactiveDescendant);
        for (var i = 0; i < found.length; i++) {
            if (isVisible(found[i])) return true;
        }
        return false;
    }
    function scan(root) {
        var all = root.querySelectorAll('*');
        for (var i = 0; i < all.length; i++) {
            var el = all[i];
            if (el.shadowRoot) scan(el.shadowRoot);
            if (el.closest && el.closest('[hidden], [aria-hidden="true"]')) continue;
            var tagName = el.tagName.toLowerCase();
            var role = el.getAttribute('role');
            var explicitRole = role ? role.trim().toLowerCase() : '';
            if (explicitRole && interactiveRoles[explicitRole]) continue;
            if (tagName === 'details') continue;
            var isNative = !!interactiveTags[tagName];
            if (isNative && !explicitRole && hasInteractiveImplicitRole(el, tagName)) continue;
            if (tagName === 'a' && !explicitRole && hasVisibleControl(el)) continue;
            var computedStyle = getComputedStyle(el);
            var hasCursorPointer = computedStyle.cursor === 'pointer';
            var hasOnClick = el.hasAttribute('onclick') || el.onclick !== null;
            var tabIndex = el.getAttribute('tabindex');
            var hasTabIndex = tabIndex !== null && tabIndex !== '-1';
            var ce = el.getAttribute('contenteditable');
            var isEditable = ce === '' || ce === 'true';
            if (!hasCursorPointer && !hasOnClick && !hasTabIndex && !isEditable) continue;
            // Skip elements that only inherit cursor:pointer from an ancestor.
            if (hasCursorPointer && !hasOnClick && !hasTabIndex && !isEditable) {
                var parent = el.assignedSlot || el.parentElement ||
                    (el.parentNode && el.parentNode.host);
                if (parent && getComputedStyle(parent).cursor === 'pointer') continue;
            }
            var text = (el.textContent || '').trim().slice(0, 100);
            var rect = el.getBoundingClientRect();
            if (rect.width === 0 || rect.height === 0) continue;
            // A <label> styled as a card around a display:none radio/checkbox.
            var hiddenInputType = null;
            var hiddenInputChecked = null;
            var hiddenInput = el.querySelector('input[type="radio"], input[type="checkbox"]');
            if (hiddenInput) {
                var hs = getComputedStyle(hiddenInput);
                if (hs.display === 'none' || hs.visibility === 'hidden' || hiddenInput.hidden) {
                    hiddenInputType = hiddenInput.type;
                    hiddenInputChecked = hiddenInput.indeterminate ? 'mixed' : String(hiddenInput.checked);
                }
            }
            els.push(el);
            infos.push({
                text: text, tagName: tagName, isNative: isNative, hasOnClick: hasOnClick,
                hasCursorPointer: hasCursorPointer, hasTabIndex: hasTabIndex, isEditable: isEditable,
                hiddenInputType: hiddenInputType, hiddenInputChecked: hiddenInputChecked
            });
        }
    }
    scan(document.body);
    return result;
})()
"#;

/// Backend ids of the elements laid out where no scrolling reaches: wholly past the left or
/// right edge of the page (above the top may only be scrolled up inside a panel). One layout
/// read for the whole document; bounds are
/// in page coordinates and include CSS transforms (a panel slid shut with `translateX(100%)`).
async fn offscreen_scan(cdp: &dyn CdpTransport, session: Option<&str>) -> Result<BTreeSet<i64>> {
    let s = cdp
        .send(
            session,
            "DOMSnapshot.captureSnapshot",
            json!({"computedStyles": []}),
        )
        .await?;
    Ok(offscreen_ids(&s))
}

/// The ids `offscreen_scan` reports, from a `DOMSnapshot.captureSnapshot` result.
fn offscreen_ids(s: &Value) -> BTreeSet<i64> {
    let d = &s["documents"][0];
    let width = d["contentWidth"].as_f64().unwrap_or(0.0);
    let ids = d["nodes"]["backendNodeId"].as_array();
    let index = d["layout"]["nodeIndex"].as_array();
    let bounds = d["layout"]["bounds"].as_array();
    let (Some(ids), Some(index), Some(bounds)) = (ids, index, bounds) else {
        return BTreeSet::new();
    };
    index
        .iter()
        .zip(bounds)
        .filter_map(|(i, b)| {
            let b: Vec<f64> = b.as_array()?.iter().filter_map(Value::as_f64).collect();
            let &[x, _, w, h] = b.as_slice() else {
                return None;
            };
            let off = w > 0.0 && h > 0.0 && (x >= width || x + w <= 0.0);
            off.then(|| ids.get(i.as_u64()? as usize)?.as_i64())?
        })
        .collect()
}

/// Elements that look chosen though nothing but styling says so: a class word like `selected`
/// or `is-active`, or, among similar sibling controls, the few with a coloured background
/// while the rest are white, grey or clear (a filled category pill, a filled "Yes"). A pair
/// counts only at equal widths or with the same classes (one component), so a primary "Save"
/// beside "Cancel" is not a choice; a form's submit button never is. Returns elements.
const CHOSEN_SCAN_JS: &str = r#"
(function() {
    var out = [];
    if (!document.body) return out;
    var word = /(^|[-_\s])(selected|checked|chosen|active|current)($|[-_\s])/i;
    var rgb = function(c) {
        var m = c.match(/[\d.]+/g);
        return m ? m.map(Number) : [0, 0, 0, 0];
    };
    var filled = function(el) {
        var c = rgb(getComputedStyle(el).backgroundColor);
        if (c.length > 3 && c[3] < 0.5) return false;
        return (Math.max(c[0], c[1], c[2]) - Math.min(c[0], c[1], c[2])) / 255 >= 0.25;
    };
    var control = function(el) {
        if ((el.type === 'submit' && el.form) || el.disabled) return false;
        if (el.matches('button, [role=button], [role=tab], [role=option], [role=radio], [onclick]')) return true;
        return getComputedStyle(el).cursor === 'pointer';
    };
    var shown = function(el) {
        var r = el.getBoundingClientRect();
        return r.width > 0 && r.height > 0;
    };
    var seen = new Set();
    var all = document.body.querySelectorAll('*');
    for (var i = 0; i < all.length; i++) {
        var el = all[i];
        var cls = typeof el.className === 'string' ? el.className : '';
        if (cls && word.test(cls) && control(el) && shown(el)) seen.add(el);
        var kids = [];
        for (var k = el.firstElementChild; k; k = k.nextElementSibling) {
            if (k.tagName === (kids[0] || k).tagName && control(k) && shown(k)) kids.push(k);
        }
        if (kids.length < 2 || kids.length > 30) continue;
        var on = kids.filter(filled);
        if (on.length === 0 || on.length * 2 > kids.length) continue;
        if (kids.length === 2) {
            var w = kids.map(function(k) { return k.getBoundingClientRect().width; });
            var same = kids[0].className && kids[0].className === kids[1].className;
            if (Math.abs(w[0] - w[1]) > 2 && !same) continue;
        }
        on.forEach(function(k) { seen.add(k); });
    }
    seen.forEach(function(el) { out.push(el); });
    return out;
})()
"#;

/// Backend ids of the elements `CHOSEN_SCAN_JS` finds. Best effort.
async fn chosen_scan(cdp: &dyn CdpTransport, session: Option<&str>) -> Result<BTreeSet<i64>> {
    let r = chosen_scan_inner(cdp, session).await;
    release(cdp, session, CURSOR_GROUP).await;
    r
}

async fn chosen_scan_inner(cdp: &dyn CdpTransport, session: Option<&str>) -> Result<BTreeSet<i64>> {
    let r = cdp
        .send(
            session,
            "Runtime.evaluate",
            json!({"expression": CHOSEN_SCAN_JS, "returnByValue": false, "objectGroup": CURSOR_GROUP}),
        )
        .await?;
    let Some(list) = r["result"]["objectId"].as_str() else {
        return Ok(BTreeSet::new());
    };
    let objects = array_object_ids(cdp, session, list).await?;
    let described = join_all(
        objects
            .iter()
            .map(|id| cdp.send(session, "DOM.describeNode", json!({ "objectId": id }))),
    )
    .await;
    Ok(described
        .into_iter()
        .filter_map(|d| d.ok()?["node"]["backendNodeId"].as_i64())
        .collect())
}

/// Reads a snapshot capture of the page attached as `page_session`. `frame_sessions` maps
/// out-of-process iframe frame ids to their own flat sessions.
pub async fn capture(
    cdp: &dyn CdpTransport,
    page_session: Option<&str>,
    frame_sessions: &HashMap<String, String>,
    scope: Option<&str>,
) -> Result<Capture> {
    let s = page_session;
    cdp.send(s, "DOM.enable", json!({})).await?;
    cdp.send(s, "Accessibility.enable", json!({})).await?;

    let scope_ids = match scope {
        Some(sel) => {
            let r = scope_backend_ids(cdp, page_session, sel).await;
            release(cdp, page_session, SCOPE_GROUP).await;
            Some(r?)
        }
        None => None,
    };

    let meta = evaluate(
        cdp,
        page_session,
        "({url: location.href, title: document.title})",
    )
    .await?;
    let mut visited = HashSet::new();
    let mut frame = capture_frame(cdp, page_session, None, frame_sessions, 0, &mut visited).await?;
    frame.scope = scope_ids;
    Ok(Capture {
        url: meta["url"].as_str().unwrap_or_default().into(),
        title: meta["title"].as_str().unwrap_or_default().into(),
        page_session: page_session.map(str::to_string),
        frame,
    })
}

/// Session and `getFullAXTree` params for a frame: out-of-process frames have their own
/// session; same-process frames are read through the host session with a `frameId`.
pub(crate) fn ax_session<'a>(
    frame: Option<&str>,
    host: Option<&'a str>,
    frame_sessions: &'a HashMap<String, String>,
) -> (Value, Option<&'a str>) {
    match frame {
        Some(f) => match frame_sessions.get(f) {
            Some(s) => (json!({}), Some(s.as_str())),
            None => (json!({ "frameId": f }), host),
        },
        None => (json!({}), host),
    }
}

/// Loader of the document shown in `frame` (top when `None`) of a `Page.getFrameTree` result.
pub(crate) fn frame_loader<'a>(tree: &'a Value, frame: Option<&str>) -> Option<&'a str> {
    let f = &tree["frame"];
    if frame.is_none() || f["id"].as_str() == frame {
        return f["loaderId"].as_str().filter(|l| !l.is_empty());
    }
    tree["childFrames"]
        .as_array()?
        .iter()
        .find_map(|c| frame_loader(c, frame))
}

pub(crate) async fn current_loader(
    cdp: &dyn CdpTransport,
    session: Option<&str>,
    frame: Option<&str>,
) -> Option<String> {
    let tree = cdp
        .send(session, "Page.getFrameTree", json!({}))
        .await
        .ok()?;
    frame_loader(&tree["frameTree"], frame).map(str::to_string)
}

async fn capture_frame(
    cdp: &dyn CdpTransport,
    host: Option<&str>,
    frame_id: Option<&str>,
    frame_sessions: &HashMap<String, String>,
    depth: usize,
    visited: &mut HashSet<String>,
) -> Result<FrameCapture> {
    let (params, session) = ax_session(frame_id, host, frame_sessions);
    if session != host {
        // Defensive: the attach-time enable may have been missed for an OOPIF session.
        let _ = cdp.send(session, "DOM.enable", json!({})).await;
        let _ = cdp.send(session, "Accessibility.enable", json!({})).await;
    }
    let loader = current_loader(cdp, session, frame_id).await;
    let nodes = parse_full_tree(
        cdp.send(session, "Accessibility.getFullAXTree", params)
            .await?,
    )?;
    let loader_after = match loader {
        Some(_) => current_loader(cdp, session, frame_id).await,
        None => None,
    };

    // Child frames don't share the top document's DOM or backend ids.
    let mut cursor = if frame_id.is_none() {
        cursor_scan(cdp, session).await.unwrap_or_default()
    } else {
        BTreeMap::new()
    };
    drop_natively_interactive(&mut cursor, &nodes);

    let (offscreen, chosen) = if frame_id.is_none() {
        (
            offscreen_scan(cdp, session).await.unwrap_or_default(),
            chosen_scan(cdp, session).await.unwrap_or_default(),
        )
    } else {
        (BTreeSet::new(), BTreeSet::new())
    };

    let targets = hint_candidates(&nodes, &cursor);
    let hints = call_on_nodes(cdp, session, &targets, HINT_FUNCTION)
        .await
        .into_iter()
        .collect();

    let mut children = Vec::new();
    for bid in iframe_nodes(&nodes) {
        let Ok((child_id, name)) = describe_iframe(cdp, session, bid).await else {
            continue;
        };
        let mut child = ChildFrame {
            backend_node_id: bid,
            name,
            frame: None,
        };
        if let Some(fid) = child_id
            && depth < MAX_IFRAME_DEPTH
            && visited.insert(fid.clone())
        {
            // Unreadable children (detached, cross-origin without a session) are skipped.
            child.frame = Box::pin(capture_frame(
                cdp,
                session,
                Some(&fid),
                frame_sessions,
                depth + 1,
                visited,
            ))
            .await
            .ok();
        }
        children.push(child);
    }

    Ok(FrameCapture {
        frame_id: frame_id.map(str::to_string),
        session: session.map(str::to_string),
        loader,
        loader_after,
        nodes,
        cursor,
        hints,
        offscreen,
        chosen,
        scope: None,
        children,
    })
}

async fn evaluate(cdp: &dyn CdpTransport, session: Option<&str>, expr: &str) -> Result<Value> {
    let r = cdp
        .send(
            session,
            "Runtime.evaluate",
            json!({"expression": expr, "returnByValue": true}),
        )
        .await?;
    if let Some(e) = r.get("exceptionDetails") {
        return Err(Error::Other(format!(
            "evaluate failed: {}",
            exception_text(e)
        )));
    }
    Ok(r["result"]["value"].clone())
}

pub(crate) fn exception_text(e: &Value) -> &str {
    e["exception"]["description"]
        .as_str()
        .or_else(|| e["text"].as_str())
        .unwrap_or("")
}

async fn release(cdp: &dyn CdpTransport, session: Option<&str>, group: &str) {
    let _ = cdp
        .send(
            session,
            "Runtime.releaseObjectGroup",
            json!({ "objectGroup": group }),
        )
        .await;
}

/// Object ids held by a remote JS array, in index order.
async fn array_object_ids(
    cdp: &dyn CdpTransport,
    session: Option<&str>,
    array: &str,
) -> Result<Vec<String>> {
    let props = cdp
        .send(
            session,
            "Runtime.getProperties",
            json!({ "objectId": array, "ownProperties": true }),
        )
        .await?;
    let mut v: Vec<(usize, String)> = props["result"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|p| {
            Some((
                p["name"].as_str()?.parse().ok()?,
                p["value"]["objectId"].as_str()?.to_string(),
            ))
        })
        .collect();
    v.sort_by_key(|(i, _)| *i);
    Ok(v.into_iter().map(|(_, id)| id).collect())
}

/// Backend ids of the DOM subtrees (shadow roots and frames included) under each outermost
/// match of `selector`, mapped to the match's page-order index.
async fn scope_backend_ids(
    cdp: &dyn CdpTransport,
    session: Option<&str>,
    selector: &str,
) -> Result<BTreeMap<i64, usize>> {
    let expr = format!(
        "(function(){{ var last = null; return Array.from(document.querySelectorAll({})).filter(\
         function(el){{ if (last && last.contains(el)) return false; last = el; return true; }}); }})()",
        serde_json::to_string(selector)?
    );
    let r = cdp
        .send(
            session,
            "Runtime.evaluate",
            json!({"expression": expr, "returnByValue": false, "objectGroup": SCOPE_GROUP}),
        )
        .await?;
    if let Some(e) = r.get("exceptionDetails") {
        return Err(Error::Locator(format!(
            "invalid selector {selector:?}: {}",
            exception_text(e)
        )));
    }
    let no_match = || Error::NotFound(format!("selector {selector:?} matched no element"));
    let array = r["result"]["objectId"].as_str().ok_or_else(no_match)?;
    let matches = array_object_ids(cdp, session, array).await?;
    if matches.is_empty() {
        return Err(no_match());
    }
    let described = join_all(matches.iter().map(|id| {
        cdp.send(
            session,
            "DOM.describeNode",
            json!({ "objectId": id, "depth": -1, "pierce": true }),
        )
    }))
    .await;
    let mut ids = BTreeMap::new();
    for (i, d) in described.into_iter().enumerate() {
        collect_backend_ids(&d?["node"], i, &mut ids);
    }
    Ok(ids)
}

fn collect_backend_ids(node: &Value, idx: usize, ids: &mut BTreeMap<i64, usize>) {
    if let Some(id) = node["backendNodeId"].as_i64() {
        ids.entry(id).or_insert(idx);
    }
    for key in ["children", "shadowRoots"] {
        for c in node[key].as_array().into_iter().flatten() {
            collect_backend_ids(c, idx, ids);
        }
    }
    if node.get("contentDocument").is_some() {
        collect_backend_ids(&node["contentDocument"], idx, ids);
    }
}

async fn cursor_scan(
    cdp: &dyn CdpTransport,
    session: Option<&str>,
) -> Result<BTreeMap<i64, CursorInfo>> {
    let r = cursor_scan_inner(cdp, session).await;
    release(cdp, session, CURSOR_GROUP).await;
    r
}

async fn cursor_scan_inner(
    cdp: &dyn CdpTransport,
    session: Option<&str>,
) -> Result<BTreeMap<i64, CursorInfo>> {
    let s = session;
    // Elements stay in the page as a JS array; backend ids come from their object ids, so
    // the DOM is never tagged.
    let r = cdp
        .send(
            s,
            "Runtime.evaluate",
            json!({"expression": CURSOR_SCAN_JS, "returnByValue": false, "objectGroup": CURSOR_GROUP}),
        )
        .await?;
    let Some(result) = r["result"]["objectId"].as_str() else {
        return Ok(BTreeMap::new());
    };
    let call = |f: &str, by_value: bool| {
        cdp.send(
            s,
            "Runtime.callFunctionOn",
            json!({"objectId": result, "functionDeclaration": f, "returnByValue": by_value}),
        )
    };
    let infos = call("function() { return this.infos; }", true).await?;
    let infos = infos["result"]["value"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    if infos.is_empty() {
        return Ok(BTreeMap::new());
    }
    let els = call("function() { return this.els; }", false).await?;
    let els = els["result"]["objectId"]
        .as_str()
        .ok_or_else(|| Error::Other("cursor scan returned no element list".into()))?;
    let objects = array_object_ids(cdp, session, els).await?;
    let described = join_all(
        objects
            .iter()
            .map(|id| cdp.send(s, "DOM.describeNode", json!({ "objectId": id }))),
    )
    .await;
    Ok(described
        .into_iter()
        .zip(&infos)
        .filter_map(|(d, info)| {
            Some((
                d.ok()?["node"]["backendNodeId"].as_i64()?,
                CursorInfo::from_scan(info),
            ))
        })
        .collect())
}

/// Calls `function` on each node in parallel; returns the non-empty string results.
pub(crate) async fn call_on_nodes(
    cdp: &dyn CdpTransport,
    session: Option<&str>,
    nodes: &[i64],
    function: &str,
) -> Vec<(i64, String)> {
    let calls = nodes.iter().map(|&bid| async move {
        let node = cdp
            .send(session, "DOM.resolveNode", json!({ "backendNodeId": bid }))
            .await
            .ok()?;
        let r = cdp
            .send(
                session,
                "Runtime.callFunctionOn",
                json!({
                    "objectId": node["object"]["objectId"],
                    "functionDeclaration": function,
                    "returnByValue": true,
                }),
            )
            .await
            .ok()?;
        let v = r["result"]["value"].as_str()?;
        (!v.is_empty()).then(|| (bid, v.to_string()))
    });
    join_all(calls).await.into_iter().flatten().collect()
}

/// Child frame id and `title`/`name` label of an `<iframe>` element.
async fn describe_iframe(
    cdp: &dyn CdpTransport,
    session: Option<&str>,
    bid: i64,
) -> Result<(Option<String>, Option<String>)> {
    let d = cdp
        .send(
            session,
            "DOM.describeNode",
            json!({ "backendNodeId": bid, "depth": 1 }),
        )
        .await?;
    let n = &d["node"];
    let frame = n["contentDocument"]["frameId"]
        .as_str()
        .or_else(|| n["frameId"].as_str())
        .map(str::to_string);
    let attr = |want: &str| {
        n["attributes"]
            .as_array()?
            .chunks(2)
            .find(|p| p[0].as_str().is_some_and(|k| k.eq_ignore_ascii_case(want)))
            .and_then(|p| p.get(1)?.as_str())
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(str::to_string)
    };
    Ok((frame, attr("title").or_else(|| attr("name"))))
}

#[cfg(test)]
mod tests {

    #[test]
    fn offscreen_ids_are_past_the_page_edges_but_not_below() {
        let snap = json!({"documents": [{
            "contentWidth": 1000,
            "nodes": {"backendNodeId": [1, 2, 3, 4, 5, 6]},
            "layout": {
                "nodeIndex": [1, 2, 3, 4, 5],
                "bounds": [
                    [1000, 0, 300, 600],   // slid out to the right
                    [-200, 0, 200, 50],    // slid out to the left
                    [10, -80, 100, 40],    // scrolled up inside a panel: scrolling reaches it
                    [10, 5000, 100, 40],   // below the fold: scrolling reaches it
                    [1200, 0, 0, 0],       // no box
                ],
            },
        }]});
        assert_eq!(offscreen_ids(&snap), BTreeSet::from([2, 3]));
    }

    use super::*;

    #[test]
    fn frame_loader_finds_nested_frames() {
        let tree = json!({
            "frame": {"id": "top", "loaderId": "L0"},
            "childFrames": [{"frame": {"id": "a", "loaderId": "LA"},
                             "childFrames": [{"frame": {"id": "b", "loaderId": ""}}]}]
        });
        assert_eq!(frame_loader(&tree, None), Some("L0"));
        assert_eq!(frame_loader(&tree, Some("a")), Some("LA"));
        assert_eq!(
            frame_loader(&tree, Some("b")),
            None,
            "empty loader is unknown"
        );
        assert_eq!(frame_loader(&tree, Some("zz")), None);
    }

    #[test]
    fn ax_session_uses_oopif_session_or_frame_param() {
        let m = HashMap::from([("oop".to_string(), "S2".to_string())]);
        assert_eq!(
            ax_session(Some("oop"), Some("S1"), &m),
            (json!({}), Some("S2"))
        );
        assert_eq!(
            ax_session(Some("same"), Some("S1"), &m),
            (json!({"frameId": "same"}), Some("S1"))
        );
        assert_eq!(ax_session(None, Some("S1"), &m), (json!({}), Some("S1")));
    }
}
