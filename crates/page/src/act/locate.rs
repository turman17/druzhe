//! Finds elements by `Locator` in every frame of the page: CSS (open shadow roots pierced),
//! XPath, label, nearby text and role+name (via `Accessibility.queryAXTree`). All set fields
//! must match the same element; `frame_url_pattern` limits the frames searched.

use std::collections::{HashMap, HashSet};

use bagent_cdp::CdpTransport;
use bagent_core::{Error, Locator, Result};
use serde_json::{Value, json};

use super::{ACT_GROUP, Frames, js_error};
use crate::resolve::ResolvedNode;

/// Isolated-world contexts for same-process child frames, keyed by (session, frame id) and
/// reused while the frame shows the same document (loader id).
pub type ContextCache = HashMap<(Option<String>, String), (String, i64)>;

const DEEP_JS: &str = "const deep = (root, sel) => { const out = Array.from(root.querySelectorAll(sel)); \
    for (const el of root.querySelectorAll('*')) if (el.shadowRoot) out.push(...deep(el.shadowRoot, sel)); \
    return out; }; const norm = (s) => (s || '').replace(/\\s+/g, ' ').trim().toLowerCase();";

/// One document to search: the session that owns it and, for same-process child frames, the
/// isolated-world context to evaluate in.
#[derive(Debug, Clone)]
struct Doc {
    session: Option<String>,
    url: String,
    context: Option<i64>,
}

/// `*` matches any run of characters; without `*` the pattern must equal the text.
pub fn glob_match(pattern: &str, text: &str) -> bool {
    let parts: Vec<&str> = pattern.split('*').collect();
    if parts.len() == 1 {
        return pattern == text;
    }
    let (first, last) = (parts[0], parts[parts.len() - 1]);
    if !text.starts_with(first) || text.len() < first.len() + last.len() || !text.ends_with(last) {
        return false;
    }
    let mut rest = &text[first.len()..text.len() - last.len()];
    for p in &parts[1..parts.len() - 1] {
        match rest.find(p) {
            Some(i) => rest = &rest[i + p.len()..],
            None => return false,
        }
    }
    true
}

fn collect_frames(
    tree: &Value,
    session: Option<&str>,
    main: bool,
    frames: &Frames,
    out: &mut Vec<(Option<String>, String, String, String, bool)>,
) {
    let f = &tree["frame"];
    let id = f["id"].as_str().unwrap_or_default();
    // Out-of-process frames are searched through their own session.
    if !main && frames.session_of(id).is_some_and(|s| Some(s) != session) {
        return;
    }
    out.push((
        session.map(str::to_string),
        id.to_string(),
        f["url"].as_str().unwrap_or_default().to_string(),
        f["loaderId"].as_str().unwrap_or_default().to_string(),
        main,
    ));
    for c in tree["childFrames"].as_array().into_iter().flatten() {
        collect_frames(c, session, false, frames, out);
    }
}

async fn documents(
    cdp: &dyn CdpTransport,
    frames: &Frames,
    cache: &mut ContextCache,
) -> Result<Vec<Doc>> {
    let mut raw = Vec::new();
    let mut sessions = vec![frames.top.as_deref()];
    sessions.extend(frames.oopifs.keys().map(|s| Some(s.as_str())));
    for s in sessions {
        // A detaching frame session must not fail the whole search.
        let Ok(tree) = cdp.send(s, "Page.getFrameTree", json!({})).await else {
            if s == frames.top.as_deref() {
                return Err(Error::Transport("page session is gone".into()));
            }
            continue;
        };
        collect_frames(&tree["frameTree"], s, true, frames, &mut raw);
    }
    let mut docs = Vec::with_capacity(raw.len());
    for (session, frame_id, url, loader, main) in raw {
        let context = if main {
            None
        } else {
            let key = (session.clone(), frame_id.clone());
            match cache.get(&key) {
                Some((l, c)) if *l == loader => Some(*c),
                _ => {
                    let Ok(w) = cdp
                        .send(
                            session.as_deref(),
                            "Page.createIsolatedWorld",
                            json!({"frameId": frame_id, "worldName": "bagent"}),
                        )
                        .await
                    else {
                        continue;
                    };
                    let c = w["executionContextId"].as_i64().unwrap_or_default();
                    cache.insert(key, (loader, c));
                    Some(c)
                }
            }
        };
        docs.push(Doc {
            session,
            url,
            context,
        });
    }
    Ok(docs)
}

/// Evaluates `expr` (an array of elements) in `doc` and returns their backend node ids.
async fn query_js(cdp: &dyn CdpTransport, doc: &Doc, expr: &str) -> Result<Vec<i64>> {
    let mut p = json!({"expression": format!("(() => {{ {DEEP_JS} return {expr}; }})()"),
                       "objectGroup": ACT_GROUP});
    if let Some(c) = doc.context {
        p["contextId"] = c.into();
    }
    let s = doc.session.as_deref();
    let r = cdp.send(s, "Runtime.evaluate", p).await?;
    if let Some(e) = r.get("exceptionDetails") {
        return Err(Error::Locator(js_error(e).to_string()));
    }
    let Some(array) = r["result"]["objectId"].as_str() else {
        return Ok(Vec::new());
    };
    let props = cdp
        .send(
            s,
            "Runtime.getProperties",
            json!({"objectId": array, "ownProperties": true}),
        )
        .await?;
    let mut items: Vec<(usize, &str)> = props["result"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|p| {
            Some((
                p["name"].as_str()?.parse().ok()?,
                p["value"]["objectId"].as_str()?,
            ))
        })
        .collect();
    items.sort_by_key(|(i, _)| *i);
    let mut ids = Vec::with_capacity(items.len());
    for (_, obj) in items {
        let d = cdp
            .send(s, "DOM.describeNode", json!({ "objectId": obj }))
            .await?;
        if let Some(b) = d["node"]["backendNodeId"].as_i64() {
            ids.push(b);
        }
    }
    Ok(ids)
}

async fn query_ax(
    cdp: &dyn CdpTransport,
    doc: &Doc,
    role: Option<&str>,
    name: Option<&str>,
) -> Result<Vec<i64>> {
    let s = doc.session.as_deref();
    let mut p = json!({"expression": "document", "objectGroup": ACT_GROUP});
    if let Some(c) = doc.context {
        p["contextId"] = c.into();
    }
    let d = cdp.send(s, "Runtime.evaluate", p).await?;
    let mut q = json!({ "objectId": d["result"]["objectId"] });
    if let Some(r) = role {
        q["role"] = r.into();
    }
    if let Some(n) = name {
        q["accessibleName"] = n.into();
    }
    let _ = cdp.send(s, "Accessibility.enable", json!({})).await;
    let r = cdp.send(s, "Accessibility.queryAXTree", q).await?;
    Ok(r["nodes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|n| n["ignored"] != true)
        .filter_map(|n| n["backendDOMNodeId"].as_i64())
        .collect())
}

fn non_empty(o: &Option<String>) -> Option<&str> {
    o.as_deref().map(str::trim).filter(|s| !s.is_empty())
}

/// JS array expressions for the DOM-side fields of `loc`.
fn js_strategies(loc: &Locator) -> Result<Vec<String>> {
    let lit = |s: &str| serde_json::to_string(s).map_err(Error::from);
    let mut out = Vec::new();
    if let Some(css) = non_empty(&loc.css) {
        out.push(format!("deep(document, {})", lit(css)?));
    }
    if let Some(xp) = non_empty(&loc.xpath) {
        out.push(format!(
            "(() => {{ const r = document.evaluate({}, document, null, XPathResult.ORDERED_NODE_SNAPSHOT_TYPE, null); \
             const out = []; for (let i = 0; i < r.snapshotLength; i++) {{ const n = r.snapshotItem(i); \
             if (n.nodeType === 1) out.push(n); }} return out; }})()",
            lit(xp)?
        ));
    }
    if let Some(label) = non_empty(&loc.label) {
        out.push(format!(
            "(() => {{ const want = norm({}); const out = new Set(); \
             for (const l of deep(document, 'label')) if (norm(l.innerText) === want && l.control) out.add(l.control); \
             for (const el of deep(document, '[aria-label], [placeholder], [aria-labelledby]')) {{ \
               if (norm(el.getAttribute('aria-label')) === want || norm(el.getAttribute('placeholder')) === want) out.add(el); \
               const ids = el.getAttribute('aria-labelledby'); \
               if (ids && norm(ids.split(/\\s+/).map((id) => {{ const n = document.getElementById(id); return n ? n.innerText : ''; }}).join(' ')) === want) out.add(el); \
             }} return Array.from(out); }})()",
            lit(label)?
        ));
    }
    if let Some(text) = non_empty(&loc.text_near) {
        out.push(format!(
            "(() => {{ const want = norm({}); \
             const hit = new Set(deep(document, 'body *').filter((el) => !/^(SCRIPT|STYLE|NOSCRIPT|TEMPLATE)$/.test(el.tagName) \
               && el.getClientRects().length > 0 && norm(el.innerText).includes(want))); \
             const sel = 'a[href], button, input, select, textarea, summary, label, [role], [contenteditable], [tabindex]'; \
             const out = new Set(); \
             for (const el of hit) if (!Array.from(el.children).some((c) => hit.has(c))) out.add(el.closest(sel) || el); \
             return Array.from(out); }})()",
            lit(text)?
        ));
    }
    Ok(out)
}

/// Every element matching all set fields of `loc`, as (session, backend node id) in frame and
/// document order.
pub async fn locate_all(
    cdp: &dyn CdpTransport,
    frames: &Frames,
    cache: &mut ContextCache,
    loc: &Locator,
) -> Result<Vec<(Option<String>, i64)>> {
    loc.validate()?;
    let js = js_strategies(loc)?;
    let (role, name) = (non_empty(&loc.role), non_empty(&loc.name));
    let mut hits = Vec::new();
    for doc in documents(cdp, frames, cache).await? {
        if let Some(p) = non_empty(&loc.frame_url_pattern)
            && !glob_match(p, &doc.url)
        {
            continue;
        }
        let mut sets: Vec<Vec<i64>> = Vec::new();
        if role.is_some() || name.is_some() {
            sets.push(query_ax(cdp, &doc, role, name).await?);
        }
        for expr in &js {
            sets.push(query_js(cdp, &doc, expr).await?);
        }
        let mut sets = sets.into_iter();
        let first = sets.next().unwrap_or_default();
        let rest: Vec<HashSet<i64>> = sets.map(|s| s.into_iter().collect()).collect();
        hits.extend(
            first
                .into_iter()
                .filter(|b| rest.iter().all(|s| s.contains(b)))
                .map(|b| (doc.session.clone(), b)),
        );
    }
    // Same-process frames can be reached from more than one document; keep the first.
    let mut seen = HashSet::new();
    hits.retain(|h| seen.insert(h.clone()));
    Ok(hits)
}

/// The single element matching `loc`; zero or several matches are errors.
pub async fn locate_unique(
    cdp: &dyn CdpTransport,
    frames: &Frames,
    cache: &mut ContextCache,
    loc: &Locator,
) -> Result<ResolvedNode> {
    let hits = locate_all(cdp, frames, cache, loc).await?;
    let desc = serde_json::to_string(loc)?;
    let (session, bid) = match hits.as_slice() {
        [one] => one.clone(),
        [] => {
            return Err(Error::NotFound(format!(
                "no element matches locator {desc}"
            )));
        }
        many => {
            return Err(Error::NotFound(format!(
                "ambiguous: locator {desc} matches {} elements; add fields to narrow it",
                many.len()
            )));
        }
    };
    let r = cdp
        .send(
            session.as_deref(),
            "DOM.resolveNode",
            json!({"backendNodeId": bid, "objectGroup": ACT_GROUP}),
        )
        .await?;
    let object_id = r["object"]["objectId"]
        .as_str()
        .ok_or_else(|| Error::NotFound(format!("element for locator {desc} is gone")))?
        .to_string();
    Ok(ResolvedNode {
        session,
        backend_node_id: bid,
        object_id,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::act::Oopif;
    use crate::act::fake::Fake;

    #[test]
    fn glob() {
        assert!(glob_match("*/done", "https://x.test/done"));
        assert!(glob_match("https://*.test/*", "https://a.test/b/c"));
        assert!(glob_match("*", ""));
        assert!(glob_match("a*b*c", "abc"));
        assert!(!glob_match("a*b*c", "acb"));
        assert!(!glob_match("*/done", "https://x.test/done/1"));
        assert!(glob_match("https://x.test/", "https://x.test/"));
        assert!(!glob_match("https://x.test/", "https://x.test/a"));
        assert!(!glob_match("ab*ba", "aba"));
    }

    /// Top session T with a same-process child frame C and an OOPIF frame O (session S2).
    /// Each document's CSS query returns `css[doc]`; role queries return `ax`.
    fn page(css: HashMap<&'static str, Vec<i64>>, ax: Vec<i64>) -> Fake {
        Fake::new(move |s, m, p| match m {
            "Page.getFrameTree" if s == Some("T") => Ok(json!({"frameTree": {
            "frame": {"id": "TOP", "url": "https://a.test/", "loaderId": "L"},
            "childFrames": [
                {"frame": {"id": "C", "url": "https://a.test/inner", "loaderId": "L2"}},
                {"frame": {"id": "O", "url": "https://b.test/", "loaderId": "L3"}}
            ]}})),
            "Page.getFrameTree" => Ok(
                json!({"frameTree": {"frame": {"id": "O", "url": "https://b.test/", "loaderId": "L3"}}}),
            ),
            "Page.createIsolatedWorld" => {
                Ok(json!({"executionContextId": if p["frameId"] == "C" { 9 } else { 10 }}))
            }
            "Runtime.evaluate" => {
                let doc = match (s, p["contextId"].as_i64()) {
                    (Some("T"), None) => "top",
                    (Some("T"), Some(9)) => "inner",
                    (Some("T"), Some(_)) => "unregistered",
                    _ => "oop",
                };
                Ok(json!({"result": {"objectId": format!("arr:{doc}")}}))
            }
            "Runtime.getProperties" => {
                let doc = p["objectId"].as_str().unwrap().trim_start_matches("arr:");
                let ids = css.get(doc).cloned().unwrap_or_default();
                Ok(
                    json!({"result": ids.iter().enumerate().map(|(i, b)| json!({"name": i.to_string(), "value": {"objectId": format!("n{b}")}})).collect::<Vec<_>>()}),
                )
            }
            "DOM.describeNode" => {
                let b: i64 = p["objectId"].as_str().unwrap()[1..].parse().unwrap();
                Ok(json!({"node": {"backendNodeId": b}}))
            }
            "Accessibility.queryAXTree" => Ok(
                json!({"nodes": ax.iter().map(|b| json!({"backendDOMNodeId": b})).collect::<Vec<_>>()}),
            ),
            "DOM.resolveNode" => Ok(json!({"object": {"objectId": "resolved"}})),
            _ => Ok(json!({})),
        })
    }

    fn frames() -> Frames {
        let mut f = Frames::new(Some("T"));
        f.oopifs.insert(
            "S2".into(),
            Oopif {
                parent: Some("T".into()),
                frame_id: "O".into(),
            },
        );
        f
    }

    #[tokio::test]
    async fn searches_all_frames_with_their_sessions() {
        let f = page(
            HashMap::from([("top", vec![1]), ("inner", vec![2]), ("oop", vec![3])]),
            vec![],
        );
        let mut cache = ContextCache::new();
        let hits = locate_all(&f, &frames(), &mut cache, &Locator::css("button"))
            .await
            .unwrap();
        assert_eq!(
            hits,
            [
                (Some("T".into()), 1),
                (Some("T".into()), 2),
                (Some("S2".into()), 3)
            ]
        );
        // The isolated world is reused on the next search of the same document.
        locate_all(&f, &frames(), &mut cache, &Locator::css("button"))
            .await
            .unwrap();
        assert_eq!(f.calls("Page.createIsolatedWorld").len(), 1);
    }

    #[tokio::test]
    async fn frame_url_pattern_limits_frames() {
        let f = page(HashMap::from([("top", vec![1]), ("oop", vec![3])]), vec![]);
        let loc = Locator {
            frame_url_pattern: Some("https://b.test/*".into()),
            ..Locator::css("button")
        };
        let hits = locate_all(&f, &frames(), &mut ContextCache::new(), &loc)
            .await
            .unwrap();
        assert_eq!(hits, [(Some("S2".into()), 3)]);
    }

    #[tokio::test]
    async fn fields_intersect() {
        // role+name matches 1 and 4 in every doc; css matches 4 only in the top document.
        let f = page(HashMap::from([("top", vec![4, 5])]), vec![1, 4]);
        let loc = Locator {
            css: Some(".x".into()),
            ..Locator::role("button", "Go")
        };
        let n = locate_unique(&f, &Frames::new(Some("T")), &mut ContextCache::new(), &loc)
            .await
            .unwrap();
        assert_eq!((n.session.as_deref(), n.backend_node_id), (Some("T"), 4));
        let q = &f.calls("Accessibility.queryAXTree")[0].1;
        assert_eq!(
            (q["role"].as_str(), q["accessibleName"].as_str()),
            (Some("button"), Some("Go"))
        );
    }

    #[tokio::test]
    async fn unique_refuses_zero_and_many() {
        let f = page(HashMap::from([("top", vec![1, 2])]), vec![]);
        let e = locate_unique(
            &f,
            &Frames::new(Some("T")),
            &mut ContextCache::new(),
            &Locator::css("a"),
        )
        .await
        .unwrap_err();
        assert!(e.to_string().contains("matches 2 elements"), "{e}");
        let f = page(HashMap::new(), vec![]);
        let e = locate_unique(
            &f,
            &Frames::new(Some("T")),
            &mut ContextCache::new(),
            &Locator::css("a"),
        )
        .await
        .unwrap_err();
        assert!(e.to_string().contains("no element matches"), "{e}");
    }

    #[tokio::test]
    async fn invalid_selector_is_a_locator_error() {
        let f = Fake::new(|_, m, _| match m {
            "Page.getFrameTree" => Ok(json!({"frameTree": {"frame": {"id": "TOP", "url": "u"}}})),
            "Runtime.evaluate" => Ok(
                json!({"exceptionDetails": {"exception": {"description": "SyntaxError: '##' is not a valid selector"}}}),
            ),
            _ => Ok(json!({})),
        });
        let e = locate_all(
            &f,
            &Frames::new(Some("T")),
            &mut ContextCache::new(),
            &Locator::css("##"),
        )
        .await
        .unwrap_err();
        assert!(matches!(e, Error::Locator(_)), "{e}");
    }
}
