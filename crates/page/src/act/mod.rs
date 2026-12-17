//! Actions on a page: navigation, mouse, keyboard, form controls, scrolling and waits. Every
//! element action takes a `ResolvedNode` (from a ref or a locator) and runs in that node's
//! session; mouse and keyboard input always go to the top-level page session, which routes it
//! into frames (incl. out-of-process ones) like real input.
//!
//! The click design (content-quad center, then a hit-test that refuses covered elements)
//! follows agent-browser (Apache-2.0, `cli/src/native/click_point.rs`); see NOTICE.

mod describe;
mod form;
mod forms;
mod hold;
mod keys;
mod locate;
mod mouse;
mod sending;
mod wait;

use std::collections::HashMap;

use bagent_cdp::CdpTransport;
use bagent_core::{Error, Result};
use serde_json::{Value, json};

use crate::capture::exception_text;
use crate::resolve::ResolvedNode;

pub use describe::{describe_node, focused};
pub use form::{check, fill, select, type_into, upload};
pub(crate) use forms::snapshot as form_snapshot;
pub use hold::{Held, Holding};
pub use keys::{KeyCombo, press, type_text};
pub use locate::{ContextCache, glob_match, locate_all, locate_unique};
pub(crate) use mouse::frame_offset;
pub use mouse::{click, clickable_point, scroll};
pub use wait::{
    IDLE_CAP, NAV_TIMEOUT, SETTLE_CAP, dom_quiet, navigate, settle, top_frame, wait_idle,
    wait_load, wait_opened,
};

/// Object group for remote objects created by actions; released after each action.
pub const ACT_GROUP: &str = "bagent-act";

/// An out-of-process iframe session: the session that hosts its `<iframe>` and its frame id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Oopif {
    pub parent: Option<String>,
    pub frame_id: String,
}

/// The page's top-level session and its out-of-process iframe sessions, keyed by session id.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Frames {
    pub top: Option<String>,
    pub oopifs: HashMap<String, Oopif>,
    /// Never bring the tab to the front (Druzhe works in the background, out of the user's
    /// way): a click in a hidden tab only skips animations.
    pub quiet: bool,
}

impl Frames {
    pub fn new(top: Option<&str>) -> Self {
        Self {
            top: top.map(str::to_string),
            oopifs: HashMap::new(),
            quiet: false,
        }
    }

    /// Session of the out-of-process frame `frame_id`, if it has one.
    pub fn session_of(&self, frame_id: &str) -> Option<&str> {
        self.oopifs
            .iter()
            .find(|(_, o)| o.frame_id == frame_id)
            .map(|(s, _)| s.as_str())
    }
}

/// First line of a JS exception, without the `Error: ` prefix, so thrown messages read as ours.
fn js_error(e: &Value) -> Error {
    let text = exception_text(e);
    let line = text.lines().next().unwrap_or(text);
    Error::Other(line.strip_prefix("Error: ").unwrap_or(line).to_string())
}

/// Calls `func` with `this` = the node and `args` (CDP `CallArgument`s), returning the value.
async fn call(
    cdp: &dyn CdpTransport,
    node: &ResolvedNode,
    func: &str,
    args: Value,
) -> Result<Value> {
    let r = cdp
        .send(
            node.session.as_deref(),
            "Runtime.callFunctionOn",
            json!({"objectId": node.object_id, "functionDeclaration": func, "arguments": args,
                   "returnByValue": true, "awaitPromise": true}),
        )
        .await?;
    if let Some(e) = r.get("exceptionDetails") {
        return Err(js_error(e));
    }
    Ok(r["result"]["value"].clone())
}

/// Like `call`, but `func` returns an element (or null), which comes back as a resolved node
/// in the same session.
async fn call_node(
    cdp: &dyn CdpTransport,
    node: &ResolvedNode,
    func: &str,
) -> Result<Option<ResolvedNode>> {
    let r = cdp
        .send(
            node.session.as_deref(),
            "Runtime.callFunctionOn",
            json!({"objectId": node.object_id, "functionDeclaration": func,
                   "objectGroup": ACT_GROUP}),
        )
        .await?;
    if let Some(e) = r.get("exceptionDetails") {
        return Err(js_error(e));
    }
    match r["result"]["objectId"].as_str() {
        Some(id) => Ok(Some(described(cdp, node.session.as_deref(), id).await?)),
        None => Ok(None),
    }
}

/// A node for a remote object id: its backend id comes from `DOM.describeNode`.
async fn described(
    cdp: &dyn CdpTransport,
    session: Option<&str>,
    object_id: &str,
) -> Result<ResolvedNode> {
    let d = cdp
        .send(
            session,
            "DOM.describeNode",
            json!({ "objectId": object_id }),
        )
        .await?;
    let backend_node_id = d["node"]["backendNodeId"]
        .as_i64()
        .ok_or_else(|| Error::NotFound("element has no DOM node".into()))?;
    Ok(ResolvedNode {
        session: session.map(str::to_string),
        backend_node_id,
        object_id: object_id.to_string(),
    })
}

/// Evaluates `expr` in `session` (optionally in an execution context) and returns its value.
async fn evaluate(
    cdp: &dyn CdpTransport,
    session: Option<&str>,
    context: Option<i64>,
    expr: &str,
) -> Result<Value> {
    let mut p = json!({"expression": expr, "returnByValue": true});
    if let Some(c) = context {
        p["contextId"] = c.into();
    }
    let r = cdp.send(session, "Runtime.evaluate", p).await?;
    if let Some(e) = r.get("exceptionDetails") {
        return Err(js_error(e));
    }
    Ok(r["result"]["value"].clone())
}

/// Releases action-created remote objects in `sessions`; failures are harmless.
pub async fn release(cdp: &dyn CdpTransport, sessions: &[Option<&str>]) {
    for &s in sessions {
        let _ = cdp
            .send(
                s,
                "Runtime.releaseObjectGroup",
                json!({ "objectGroup": ACT_GROUP }),
            )
            .await;
    }
}

#[cfg(test)]
pub(crate) mod fake {
    //! Scripted transport: a handler answers each command and every call is logged.

    use std::sync::Mutex;

    use async_trait::async_trait;
    use bagent_cdp::{CdpTransport, Event};
    use bagent_core::Result;
    use serde_json::Value;
    use tokio::sync::broadcast;

    type Handler = Box<dyn Fn(Option<&str>, &str, &Value) -> Result<Value> + Send + Sync>;

    pub struct Fake {
        handler: Handler,
        pub log: Mutex<Vec<(Option<String>, String, Value)>>,
        pub events: broadcast::Sender<Event>,
    }

    impl Fake {
        pub fn new(
            h: impl Fn(Option<&str>, &str, &Value) -> Result<Value> + Send + Sync + 'static,
        ) -> Self {
            Self {
                handler: Box::new(h),
                log: Mutex::new(Vec::new()),
                events: broadcast::channel(64).0,
            }
        }

        /// Logged calls of `method`, as (session, params).
        pub fn calls(&self, method: &str) -> Vec<(Option<String>, Value)> {
            self.log
                .lock()
                .unwrap()
                .iter()
                .filter(|(_, m, _)| m == method)
                .map(|(s, _, p)| (s.clone(), p.clone()))
                .collect()
        }
    }

    #[async_trait]
    impl CdpTransport for Fake {
        async fn send(&self, s: Option<&str>, method: &str, p: Value) -> Result<Value> {
            self.log
                .lock()
                .unwrap()
                .push((s.map(str::to_string), method.to_string(), p.clone()));
            (self.handler)(s, method, &p)
        }
        fn events(&self) -> broadcast::Receiver<Event> {
            self.events.subscribe()
        }
    }
}
