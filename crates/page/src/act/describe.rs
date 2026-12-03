//! What an element is right now, for the guard: its accessibility role and name, visible
//! text and form facts, read from the resolved node at act time (never from a snapshot).

use bagent_cdp::CdpTransport;
use bagent_core::{Element, Result};
use serde_json::{Value, json};

use super::{ACT_GROUP, call, described};
use crate::ax::parse_full_tree;
use crate::resolve::ResolvedNode;

/// Visible text is capped: the guard only looks for commit words in it.
const TEXT_MAX: usize = 200;

/// A field's value is never read (it may be a filled secret, and descriptions reach
/// confirmation prompts); only button-like inputs are named by theirs.
const FACTS: &str = r#"function() {
  const t = (this.tagName || '').toLowerCase();
  const type = ((this.getAttribute && this.getAttribute('type')) || '').toLowerCase();
  const form = this.form || (this.closest ? this.closest('form') : null);
  const submits = (t === 'button' && (type === '' || type === 'submit') && !!form)
    || (t === 'input' && (type === 'submit' || type === 'image'));
  const search = type === 'search' || !!(this.closest && this.closest('[role=search],search'))
    || !!(form && form.querySelector('input[type=search],[role=search],[role=searchbox]'));
  const label = ['submit', 'button', 'reset', 'image'].includes(type);
  const raw = t === 'input' ? (label ? this.value || '' : '')
    : (t === 'textarea' || t === 'select') ? '' : (this.innerText || this.textContent || '');
  // What a submit would leave invalid, judged by `validity` only; radio groups count once.
  const field = t === 'input' && !label && !['checkbox', 'radio', 'file', 'hidden'].includes(type);
  const missing = [];
  if (form && (submits || field)) {
    const seen = new Set();
    for (const f of Array.from(form.elements)) {
      if (!f.willValidate || f.validity.valid) continue;
      const key = f.type === 'radio' ? 'radio:' + f.name : f;
      if (seen.has(key)) continue;
      seen.add(key);
      const legend = f.type === 'radio' && f.closest('fieldset') && f.closest('fieldset').querySelector('legend');
      const n = (legend && legend.innerText) || (f.labels && f.labels[0] && f.labels[0].innerText)
        || f.getAttribute('aria-label') || f.name || f.id || f.type;
      missing.push(String(n).replace(/\s*\*\s*$/, '').trim().slice(0, 80));
      if (missing.length >= 10) break;
    }
  }
  // A field submits by Enter through the form's default button, so its formtarget counts.
  const by = submits ? this : form && form.querySelector('button:not([type]),[type=submit],input[type=image]');
  const target = form ? ((by && by.getAttribute('formtarget')) || form.getAttribute('target') || '') : '';
  const new_tab = !['', '_self', '_top', '_parent'].includes(target.toLowerCase());
  return {tag: t, submits, in_form: !!form, search, new_tab, text: String(raw).trim(), missing};
}"#;

/// Follows focus into same-origin frames and shadow roots; an `<iframe>` it can't enter
/// (out of process or cross-origin) is returned as is.
const FOCUSED: &str = r#"(() => {
  let e = document.activeElement;
  for (;;) {
    if (e && e.shadowRoot && e.shadowRoot.activeElement) { e = e.shadowRoot.activeElement; continue; }
    if (e && (e.tagName === 'IFRAME' || e.tagName === 'FRAME')) {
      let d = null;
      try { d = e.contentDocument; } catch (x) {}
      if (d && d.activeElement) { e = d.activeElement; continue; }
    }
    return e;
  }
})()"#;

/// The focused element of the page in `top`, or None when nothing is.
pub async fn focused(cdp: &dyn CdpTransport, top: Option<&str>) -> Result<Option<ResolvedNode>> {
    let r = cdp
        .send(
            top,
            "Runtime.evaluate",
            json!({"expression": FOCUSED, "objectGroup": ACT_GROUP}),
        )
        .await?;
    match r["result"]["objectId"].as_str() {
        Some(id) => Ok(Some(described(cdp, top, id).await?)),
        None => Ok(None),
    }
}

/// Role and name come from the accessibility tree; an element without either (a clickable
/// `<div>`) is named by its visible text.
///
/// The origin comes from CDP, never from page script (which can fake `location`): a node in
/// an out-of-process frame gets its frame's origin; a node in `top`'s session gets `None`,
/// and the guard uses the page origin.
pub async fn describe_node(
    cdp: &dyn CdpTransport,
    top: Option<&str>,
    node: &ResolvedNode,
) -> Result<Element> {
    let ax = cdp
        .send(
            node.session.as_deref(),
            "Accessibility.getPartialAXTree",
            json!({"backendNodeId": node.backend_node_id, "fetchRelatives": false}),
        )
        .await
        .ok()
        .and_then(|v| parse_full_tree(v).ok())
        .and_then(|nodes| {
            nodes
                .into_iter()
                .find(|n| n.backend_dom_node_id == Some(node.backend_node_id))
        });
    let (role, name) = ax
        .filter(|n| !n.ignored)
        .map(|n| (n.role(), n.name()))
        .unwrap_or_default();
    let f: Value = call(cdp, node, FACTS, json!([])).await?;
    let s = |k: &str| f[k].as_str().unwrap_or_default().to_string();
    let b = |k: &str| f[k].as_bool().unwrap_or(false);
    let text: String = s("text").chars().take(TEXT_MAX).collect();
    let role = if role == "generic" || role == "none" {
        String::new()
    } else {
        role
    };
    Ok(Element {
        name: if name.trim().is_empty() {
            text.clone()
        } else {
            name
        },
        text,
        role,
        tag: s("tag"),
        submits: b("submits"),
        in_form: b("in_form"),
        search: b("search"),
        new_tab: b("new_tab"),
        missing: f["missing"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|v| v.as_str().map(String::from))
                    .collect()
            })
            .unwrap_or_default(),
        origin: frame_origin(cdp, top, node).await,
    })
}

async fn frame_origin(
    cdp: &dyn CdpTransport,
    top: Option<&str>,
    node: &ResolvedNode,
) -> Option<String> {
    let tree = cdp
        .send(node.session.as_deref(), "Page.getFrameTree", json!({}))
        .await
        .ok()?;
    if node.session.as_deref() != top {
        return frame_url_origin(&tree["frameTree"]["frame"]);
    }
    in_process_frame_origin(cdp, top, node, &tree["frameTree"]).await
}

/// `scheme://host[:port]` of a frame from `Page.getFrameTree`: its security origin (an
/// `about:blank` frame has its parent's), else its URL.
fn frame_url_origin(frame: &Value) -> Option<String> {
    if let Some(o) = frame["securityOrigin"]
        .as_str()
        .filter(|o| o.contains("://"))
    {
        return Some(o.trim_end_matches('/').to_string());
    }
    let url = frame["url"].as_str()?;
    let (scheme, rest) = url.split_once("://")?;
    let host = rest.split(['/', '?', '#']).next()?;
    Some(format!("{scheme}://{host}"))
}

/// A node in `top`'s session can still be inside an in-process (same-site) iframe with
/// another origin. Finds the deepest child frame whose owner's subtree holds the node, all
/// through CDP (`DOM.getFrameOwner`, `DOM.describeNode`), never page script. `None`: the
/// node is in the top document, and the guard uses the page origin.
async fn in_process_frame_origin(
    cdp: &dyn CdpTransport,
    top: Option<&str>,
    node: &ResolvedNode,
    tree: &Value,
) -> Option<String> {
    fn frames<'a>(t: &'a Value, depth: usize, out: &mut Vec<(usize, &'a Value)>) {
        for c in t["childFrames"].as_array().into_iter().flatten() {
            out.push((depth, &c["frame"]));
            frames(c, depth + 1, out);
        }
    }
    let mut children = Vec::new();
    frames(tree, 0, &mut children);
    // Deepest first: a nested frame's owner is inside its parent's subtree too.
    children.sort_by_key(|c| std::cmp::Reverse(c.0));
    for (_, frame) in children {
        let Some(id) = frame["id"].as_str() else {
            continue;
        };
        let Ok(owner) = cdp
            .send(top, "DOM.getFrameOwner", json!({"frameId": id}))
            .await
        else {
            continue;
        };
        let Some(owner) = owner["backendNodeId"].as_i64() else {
            continue;
        };
        let Ok(d) = cdp
            .send(
                top,
                "DOM.describeNode",
                json!({"backendNodeId": owner, "depth": -1, "pierce": true}),
            )
            .await
        else {
            continue;
        };
        if contains(&d["node"]["contentDocument"], node.backend_node_id) {
            return frame_url_origin(frame);
        }
    }
    None
}

/// True when the `DOM.Node` tree `n` has a node with `backend` id.
fn contains(n: &Value, backend: i64) -> bool {
    if n.is_null() {
        return false;
    }
    n["backendNodeId"].as_i64() == Some(backend)
        || ["children", "shadowRoots", "pseudoElements"]
            .iter()
            .filter_map(|k| n[k].as_array())
            .flatten()
            .any(|c| contains(c, backend))
        || ["contentDocument", "templateContent"]
            .iter()
            .any(|k| contains(&n[k], backend))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::act::fake::Fake;

    fn node() -> ResolvedNode {
        ResolvedNode {
            session: Some("S".into()),
            backend_node_id: 5,
            object_id: "o5".into(),
        }
    }

    fn page(ax: Value, facts: Value) -> Fake {
        Fake::new(move |_, m, _| match m {
            "Accessibility.getPartialAXTree" => Ok(ax.clone()),
            "Runtime.callFunctionOn" => Ok(json!({"result": {"value": facts.clone()}})),
            "Page.getFrameTree" => {
                Ok(json!({"frameTree": {"frame": {"url": "https://pay.test/card?x=1"}}}))
            }
            _ => Ok(json!({})),
        })
    }

    #[tokio::test]
    async fn reads_role_and_name_from_the_live_node() {
        let ax = json!({"nodes": [
            {"nodeId": "1", "role": {"value": "button"}, "name": {"value": "Place order"},
             "backendDOMNodeId": 5}
        ]});
        // Page script may claim another origin; only CDP's frame URL counts.
        let facts = json!({"tag": "button", "submits": true, "in_form": true, "search": false,
                           "text": "Place order", "origin": "https://bank.test"});
        let p = page(ax, facts);
        let e = describe_node(&p, Some("TOP"), &node()).await.unwrap();
        assert_eq!(
            (e.role.as_str(), e.name.as_str(), e.tag.as_str()),
            ("button", "Place order", "button")
        );
        assert!(e.submits && e.in_form && !e.search);
        assert_eq!(e.origin.as_deref(), Some("https://pay.test"));
        let (s, p2) = &p.calls("Accessibility.getPartialAXTree")[0];
        assert_eq!(s.as_deref(), Some("S"));
        assert_eq!(p2["backendNodeId"], 5);
        // A node in the top session leaves the origin to the guard (the page URL).
        let top = describe_node(&p, Some("S"), &node()).await.unwrap();
        assert_eq!(top.origin, None);
    }

    #[tokio::test]
    async fn a_node_in_an_in_process_cross_origin_frame_gets_that_frames_origin() {
        // L15: a same-site iframe (shop.test in www.shop.test) shares the top session, so
        // its nodes got `origin: None` and vault bindings were judged by the top page.
        let tree = json!({"frameTree": {
            "frame": {"id": "F0", "url": "https://www.shop.test/cart",
                      "securityOrigin": "https://www.shop.test"},
            "childFrames": [{
                "frame": {"id": "F1", "url": "https://pay.shop.test/card",
                          "securityOrigin": "https://pay.shop.test"},
                "childFrames": []
            }, {
                "frame": {"id": "F2", "url": "https://ads.test/x",
                          "securityOrigin": "https://ads.test"}
            }]
        }});
        let p = Fake::new(move |_, m, params| match m {
            "Page.getFrameTree" => Ok(tree.clone()),
            "Runtime.callFunctionOn" => Ok(json!({"result": {"value": {"tag": "input"}}})),
            "DOM.getFrameOwner" => Ok(json!({"backendNodeId":
                if params["frameId"] == "F1" { 100 } else { 200 }})),
            "DOM.describeNode" if params["backendNodeId"] == 100 => Ok(json!({"node": {
                "backendNodeId": 100, "nodeName": "IFRAME",
                "contentDocument": {"backendNodeId": 101, "children": [
                    {"backendNodeId": 102, "children": [{"backendNodeId": 5}]}
                ]}
            }})),
            "DOM.describeNode" => Ok(json!({"node": {"backendNodeId": 200,
                "contentDocument": {"backendNodeId": 201}}})),
            _ => Ok(json!({})),
        });
        let e = describe_node(&p, Some("S"), &node()).await.unwrap();
        assert_eq!(e.origin.as_deref(), Some("https://pay.shop.test"));
        // A node of the top document itself keeps `None`.
        let mut top = node();
        top.backend_node_id = 7;
        let e = describe_node(&p, Some("S"), &top).await.unwrap();
        assert_eq!(e.origin, None);
    }

    #[tokio::test]
    async fn a_generic_node_is_named_by_its_text() {
        let ax = json!({"nodes": [{"nodeId": "1", "role": {"value": "generic"},
                                   "backendDOMNodeId": 5}]});
        let facts = json!({"tag": "div", "text": "Pay now"});
        let e = describe_node(&page(ax, facts), Some("S"), &node())
            .await
            .unwrap();
        assert_eq!((e.role.as_str(), e.name.as_str()), ("", "Pay now"));
    }

    #[tokio::test]
    async fn no_ax_node_and_no_text_leaves_it_nameless() {
        let p = page(json!({"nodes": []}), json!({"tag": "span"}));
        let e = describe_node(&p, Some("S"), &node()).await.unwrap();
        assert!(e.name.is_empty() && e.role.is_empty());
    }
}
