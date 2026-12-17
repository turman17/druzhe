//! Turns a ref into a live DOM node: stale-document check, cached backend id, then a unique
//! role+name fallback when the node was replaced within the same document.
//!
//! Ported from agent-browser (Apache-2.0, https://github.com/vercel-labs/agent-browser,
//! `cli/src/native/element.rs`: ensure_ref_document_current, resolve_ref_object_id,
//! find_node_id_by_role_name, select_unique_node_id). Changed: errors are `bagent_core::Error`.

use std::collections::HashMap;

use bagent_cdp::CdpTransport;
use bagent_core::{Error, Ref, Result};
use serde_json::{Value, json};

use crate::ax::{AxNode, parse_full_tree};
use crate::capture::{ax_session, frame_loader};
use crate::refs::{RefEntry, RefMap};

const OBJECT_GROUP: &str = "bagent";

/// A resolved ref: the node's backend id and a remote object in `session`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedNode {
    pub session: Option<String>,
    pub backend_node_id: i64,
    pub object_id: String,
}

fn stale(r: Ref) -> Error {
    Error::NotFound(format!(
        "stale_ref: ref {r} is stale: the page navigated or the frame was removed since the snapshot; \
         take a new snapshot and use a fresh ref"
    ))
}

pub async fn resolve_ref(
    cdp: &dyn CdpTransport,
    page_session: Option<&str>,
    frame_sessions: &HashMap<String, String>,
    refs: &RefMap,
    r: Ref,
) -> Result<ResolvedNode> {
    let entry = refs.get(r).ok_or_else(|| {
        Error::NotFound(format!("stale_ref: unknown ref {r}; take a new snapshot"))
    })?;
    let frame = entry.frame_id.as_deref();
    let session = match &entry.document {
        Some((s, _)) => s.clone(),
        None => ax_session(frame, page_session, frame_sessions)
            .1
            .map(str::to_string),
    };

    if let Some((_, loader)) = &entry.document {
        // A frame tree that can't be read leaves the check to the node lookup below.
        if let Ok(tree) = cdp
            .send(session.as_deref(), "Page.getFrameTree", json!({}))
            .await
            && frame_loader(&tree["frameTree"], frame) != Some(loader.as_str())
        {
            return Err(stale(r));
        }
    }

    if let Some(bid) = entry.backend_node_id
        && let Some(object_id) = live_object(cdp, session.as_deref(), bid).await
    {
        return Ok(ResolvedNode {
            session,
            backend_node_id: bid,
            object_id,
        });
    }

    // The node is gone but the document is the same (re-render): find it again by role+name.
    let bid = find_by_role_name(cdp, session.as_deref(), frame, frame_sessions, entry, r).await?;
    let object_id = live_object(cdp, session.as_deref(), bid)
        .await
        .ok_or_else(|| stale(r))?;
    Ok(ResolvedNode {
        session,
        backend_node_id: bid,
        object_id,
    })
}

/// Object id of a node that is still connected to its document.
async fn live_object(cdp: &dyn CdpTransport, session: Option<&str>, bid: i64) -> Option<String> {
    let r = cdp
        .send(
            session,
            "DOM.resolveNode",
            json!({"backendNodeId": bid, "objectGroup": OBJECT_GROUP}),
        )
        .await
        .ok()?;
    let id = r["object"]["objectId"].as_str()?.to_string();
    let c = cdp
        .send(
            session,
            "Runtime.callFunctionOn",
            json!({"objectId": id, "functionDeclaration": "function() { return this.isConnected; }",
                   "returnByValue": true}),
        )
        .await;
    if matches!(&c, Ok(v) if v["result"]["value"] == Value::Bool(false)) {
        let _ = cdp
            .send(session, "Runtime.releaseObject", json!({"objectId": id}))
            .await;
        return None;
    }
    Some(id)
}

async fn find_by_role_name(
    cdp: &dyn CdpTransport,
    session: Option<&str>,
    frame: Option<&str>,
    frame_sessions: &HashMap<String, String>,
    entry: &RefEntry,
    r: Ref,
) -> Result<i64> {
    if entry.nth.is_some() {
        return Err(Error::NotFound(format!(
            "ambiguous: ref {r} ({} {:?}) is stale and the snapshot had several matches; take a new snapshot",
            entry.role, entry.name
        )));
    }
    // Same-process frames are read through their host session with a frameId.
    let params = match frame {
        Some(f) if frame_sessions.get(f).map(String::as_str) != session => {
            json!({ "frameId": f })
        }
        _ => json!({}),
    };
    let nodes = parse_full_tree(
        cdp.send(session, "Accessibility.getFullAXTree", params)
            .await?,
    )?;
    select_unique(&nodes, &entry.role, &entry.name, r)
}

fn select_unique(nodes: &[AxNode], role: &str, name: &str, r: Ref) -> Result<i64> {
    let mut found = nodes
        .iter()
        .filter(|n| !n.ignored && n.role() == role && n.name() == name);
    match (found.next(), found.next()) {
        (Some(n), None) => n
            .backend_dom_node_id
            .ok_or_else(|| Error::NotFound(format!("ref {r}: match has no DOM node"))),
        (Some(_), Some(_)) => Err(Error::NotFound(format!(
            "ambiguous: ref {r} is stale and several {role} {name:?} elements now match; take a new snapshot"
        ))),
        (None, _) => Err(Error::NotFound(format!(
            "stale_ref: ref {r} is stale: no {role} {name:?} element on the page any more"
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use bagent_cdp::Event;
    use tokio::sync::broadcast;

    /// Fake page: one top document with loader `loader`; `live` backend ids resolve to
    /// connected nodes, `detached` ones to disconnected nodes; `ax` is the AX tree.
    struct FakePage {
        loader: &'static str,
        live: Vec<i64>,
        detached: Vec<i64>,
        ax: Value,
        events: broadcast::Sender<Event>,
    }

    impl FakePage {
        fn new(loader: &'static str, live: Vec<i64>, detached: Vec<i64>, ax: Value) -> Self {
            Self {
                loader,
                live,
                detached,
                ax,
                events: broadcast::channel(1).0,
            }
        }
    }

    #[async_trait]
    impl CdpTransport for FakePage {
        async fn send(&self, _: Option<&str>, method: &str, p: Value) -> Result<Value> {
            match method {
                "Page.getFrameTree" => {
                    Ok(json!({"frameTree": {"frame": {"id": "top", "loaderId": self.loader}}}))
                }
                "DOM.resolveNode" => {
                    let b = p["backendNodeId"].as_i64().unwrap();
                    if self.live.contains(&b) || self.detached.contains(&b) {
                        Ok(json!({"object": {"objectId": format!("obj{b}")}}))
                    } else {
                        Err(Error::Cdp {
                            code: -32000,
                            message: "No node with given id found".into(),
                        })
                    }
                }
                "Runtime.callFunctionOn" => {
                    let b: i64 = p["objectId"].as_str().unwrap()[3..].parse().unwrap();
                    Ok(json!({"result": {"value": self.live.contains(&b)}}))
                }
                "Accessibility.getFullAXTree" => Ok(self.ax.clone()),
                _ => Ok(json!({})),
            }
        }
        fn events(&self) -> broadcast::Receiver<Event> {
            self.events.subscribe()
        }
    }

    fn map_with(role: &str, name: &str, bid: i64, nth: Option<usize>) -> (RefMap, Ref) {
        let mut m = RefMap::new();
        let known = m.observe_document(Some("S"), None, Some("S"), Some("L1"));
        let r = m.allocate(Some("S"), None, Some(bid), known);
        let e = RefEntry {
            backend_node_id: Some(bid),
            role: role.into(),
            name: name.into(),
            nth,
            frame_id: None,
            document: None,
        };
        m.insert(r, e, Some("S"), None);
        (m, r)
    }

    fn ax(nodes: &[(&str, &str, i64)]) -> Value {
        json!({"nodes": nodes.iter().enumerate().map(|(i, (role, name, b))| json!({
            "nodeId": i.to_string(), "role": {"value": role}, "name": {"value": name},
            "backendDOMNodeId": b
        })).collect::<Vec<_>>()})
    }

    async fn go(page: FakePage, m: &RefMap, r: Ref) -> Result<ResolvedNode> {
        resolve_ref(&page, Some("S"), &HashMap::new(), m, r).await
    }

    #[tokio::test]
    async fn live_node_resolves_by_backend_id() {
        let (m, r) = map_with("button", "Go", 7, None);
        let n = go(FakePage::new("L1", vec![7], vec![], ax(&[])), &m, r)
            .await
            .unwrap();
        assert_eq!((n.backend_node_id, n.object_id.as_str()), (7, "obj7"));
    }

    #[tokio::test]
    async fn unknown_ref_is_an_error() {
        let (m, _) = map_with("button", "Go", 7, None);
        let e = go(FakePage::new("L1", vec![7], vec![], ax(&[])), &m, Ref(99)).await;
        let e = e.unwrap_err().to_string();
        assert!(e.starts_with("stale_ref: unknown ref @e99"), "{e}");
    }

    #[tokio::test]
    async fn navigated_document_makes_ref_stale() {
        let (m, r) = map_with("button", "Go", 7, None);
        let e = go(FakePage::new("L2", vec![7], vec![], ax(&[])), &m, r).await;
        let e = e.unwrap_err().to_string();
        assert!(
            e.starts_with("stale_ref: ") && e.contains("is stale"),
            "{e}"
        );
    }

    #[tokio::test]
    async fn replaced_node_falls_back_to_unique_role_name() {
        let (m, r) = map_with("button", "Go", 7, None);
        let tree = ax(&[("button", "Go", 9), ("button", "Stop", 10)]);
        let n = go(FakePage::new("L1", vec![9], vec![7], tree), &m, r)
            .await
            .unwrap();
        assert_eq!(n.backend_node_id, 9);
    }

    #[tokio::test]
    async fn ambiguous_fallback_is_refused() {
        let (m, r) = map_with("button", "Go", 7, None);
        let tree = ax(&[("button", "Go", 9), ("button", "Go", 10)]);
        let e = go(FakePage::new("L1", vec![9, 10], vec![], tree), &m, r).await;
        let e = e.unwrap_err().to_string();
        assert!(e.starts_with("ambiguous: ") && e.contains("several"), "{e}");
    }

    #[tokio::test]
    async fn duplicate_at_snapshot_time_never_falls_back() {
        let (m, r) = map_with("button", "Go", 7, Some(1));
        let tree = ax(&[("button", "Go", 9)]);
        let e = go(FakePage::new("L1", vec![9], vec![], tree), &m, r).await;
        let e = e.unwrap_err().to_string();
        assert!(
            e.starts_with("ambiguous: ") && e.contains("several matches"),
            "{e}"
        );
    }
}
