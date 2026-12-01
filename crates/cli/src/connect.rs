//! Reaching Chrome: browser WebSocket discovery, tab listing and attaching a `CdpBrowser` to
//! a tab over either transport.

use std::sync::Arc;

use anyhow::{Context, Result, anyhow, bail};
use async_trait::async_trait;
use bagent_cdp::{CdpTransport, Event};
use bagent_core::relay::TabInfo;
use serde::Serialize;
use serde_json::{Value, json};
use tokio::sync::broadcast;
use tokio::task::JoinHandle;

/// Session id `CdpBrowser` uses for the tab's own session over the relay. `chrome.debugger`
/// addresses the attached tab with no session id, but `CdpBrowser` needs a named one.
pub const ROOT_SESSION: &str = "root";

/// Maps `ROOT_SESSION` to and from the relay's sessionless tab target.
pub struct RootSession {
    inner: Arc<dyn CdpTransport>,
    events: broadcast::Sender<Event>,
    pump: JoinHandle<()>,
}

impl RootSession {
    /// Must run inside a tokio runtime.
    pub fn new(inner: Arc<dyn CdpTransport>) -> Self {
        let (events, _) = broadcast::channel(1024);
        let mut rx = inner.events();
        let tx = events.clone();
        let pump = tokio::spawn(async move {
            loop {
                match rx.recv().await {
                    Ok(mut e) => {
                        if e.session_id.is_none() {
                            e.session_id = Some(ROOT_SESSION.into());
                        }
                        let _ = tx.send(e);
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => {}
                    Err(broadcast::error::RecvError::Closed) => return,
                }
            }
        });
        Self {
            inner,
            events,
            pump,
        }
    }
}

impl Drop for RootSession {
    fn drop(&mut self) {
        self.pump.abort();
    }
}

#[async_trait]
impl CdpTransport for RootSession {
    async fn send(
        &self,
        session_id: Option<&str>,
        method: &str,
        params: Value,
    ) -> bagent_core::Result<Value> {
        let s = session_id.filter(|s| *s != ROOT_SESSION);
        self.inner.send(s, method, params).await
    }

    fn events(&self) -> broadcast::Receiver<Event> {
        self.events.subscribe()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Tab {
    pub id: String,
    pub url: String,
    pub title: String,
    pub active: bool,
}

impl From<TabInfo> for Tab {
    fn from(t: TabInfo) -> Self {
        Self {
            id: t.id.to_string(),
            url: t.url,
            title: t.title,
            active: t.active,
        }
    }
}

/// Page targets of a directly connected browser. CDP has no "active tab" without the
/// Browser domain, so none is marked.
pub async fn direct_tabs(cdp: &dyn CdpTransport) -> Result<Vec<Tab>> {
    let v = cdp.send(None, "Target.getTargets", json!({})).await?;
    let infos = v["targetInfos"].as_array().cloned().unwrap_or_default();
    Ok(infos
        .iter()
        .filter(|t| t["type"] == "page")
        .map(|t| Tab {
            id: t["targetId"].as_str().unwrap_or_default().to_string(),
            url: t["url"].as_str().unwrap_or_default().to_string(),
            title: t["title"].as_str().unwrap_or_default().to_string(),
            active: false,
        })
        .collect())
}

/// `sel` is a tab id or an index into `tabs`; with none, the active tab, else the first
/// regular web page, else the first tab.
pub fn pick_tab<'a>(tabs: &'a [Tab], sel: Option<&str>) -> Result<&'a Tab> {
    if let Some(s) = sel {
        if let Some(t) = tabs.iter().find(|t| t.id == s) {
            return Ok(t);
        }
        if let Some(t) = s.parse::<usize>().ok().and_then(|i| tabs.get(i)) {
            return Ok(t);
        }
        bail!("no tab {s:?}; see `bagent tabs`");
    }
    let web = |t: &&Tab| t.url.starts_with("http") || t.url == "about:blank";
    tabs.iter()
        .find(|t| t.active)
        .or_else(|| tabs.iter().find(web))
        .or_else(|| tabs.first())
        .ok_or_else(|| anyhow!("Chrome has no open tabs"))
}

/// Flat-attaches to a page target and returns its session id.
pub async fn attach_target(cdp: &dyn CdpTransport, target_id: &str) -> Result<String> {
    let v = cdp
        .send(
            None,
            "Target.attachToTarget",
            json!({"targetId": target_id, "flatten": true}),
        )
        .await?;
    v["sessionId"]
        .as_str()
        .map(String::from)
        .ok_or_else(|| anyhow!("attachToTarget returned no sessionId"))
}

/// Browser WebSocket of a Chrome started with `--remote-debugging-port=port`.
pub async fn ws_from_port(port: u16) -> Result<String> {
    let url = format!("http://127.0.0.1:{port}/json/version");
    let v: Value = reqwest::get(&url)
        .await
        .with_context(|| format!("GET {url}"))?
        .json()
        .await
        .with_context(|| format!("parse {url}"))?;
    v["webSocketDebuggerUrl"]
        .as_str()
        .map(String::from)
        .ok_or_else(|| anyhow!("{url}: no webSocketDebuggerUrl"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    #[derive(Default)]
    struct FakeCdp {
        sent: Mutex<Vec<(Option<String>, String)>>,
        reply: Value,
        events: Option<broadcast::Sender<Event>>,
    }

    #[async_trait]
    impl CdpTransport for FakeCdp {
        async fn send(
            &self,
            s: Option<&str>,
            method: &str,
            _: Value,
        ) -> bagent_core::Result<Value> {
            self.sent
                .lock()
                .unwrap()
                .push((s.map(String::from), method.into()));
            Ok(self.reply.clone())
        }
        fn events(&self) -> broadcast::Receiver<Event> {
            match &self.events {
                Some(tx) => tx.subscribe(),
                None => broadcast::channel(1).1,
            }
        }
    }

    fn tab(id: &str, url: &str, active: bool) -> Tab {
        Tab {
            id: id.into(),
            url: url.into(),
            title: String::new(),
            active,
        }
    }

    #[tokio::test]
    async fn root_session_maps_both_ways() {
        let (tx, _) = broadcast::channel(8);
        let inner = Arc::new(FakeCdp {
            events: Some(tx.clone()),
            ..FakeCdp::default()
        });
        let r = RootSession::new(inner.clone());
        let mut rx = r.events();
        r.send(Some(ROOT_SESSION), "Page.enable", json!({}))
            .await
            .unwrap();
        r.send(Some("child"), "DOM.enable", json!({}))
            .await
            .unwrap();
        assert_eq!(
            *inner.sent.lock().unwrap(),
            [
                (None, "Page.enable".into()),
                (Some("child".into()), "DOM.enable".into())
            ]
        );
        // The pump subscribes asynchronously; give it a turn before emitting.
        tokio::task::yield_now().await;
        for s in [None, Some("child".to_string())] {
            tx.send(Event {
                session_id: s,
                method: "X.y".into(),
                params: Value::Null,
            })
            .unwrap();
        }
        assert_eq!(
            rx.recv().await.unwrap().session_id.as_deref(),
            Some(ROOT_SESSION)
        );
        assert_eq!(
            rx.recv().await.unwrap().session_id.as_deref(),
            Some("child")
        );
    }

    #[tokio::test]
    async fn lists_page_targets_only() {
        let cdp = FakeCdp {
            reply: json!({"targetInfos": [
                {"targetId": "A", "type": "page", "url": "https://a.test/", "title": "A"},
                {"targetId": "W", "type": "service_worker", "url": "x", "title": ""},
                {"targetId": "B", "type": "page", "url": "chrome://newtab/", "title": "New"}
            ]}),
            ..FakeCdp::default()
        };
        let tabs = direct_tabs(&cdp).await.unwrap();
        assert_eq!(
            tabs.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(),
            ["A", "B"]
        );
        assert_eq!(tabs[0].title, "A");
    }

    #[test]
    fn picks_tabs() {
        let tabs = [
            tab("A", "chrome://newtab/", false),
            tab("B", "https://b.test/", false),
            tab("C", "https://c.test/", true),
        ];
        assert_eq!(pick_tab(&tabs, None).unwrap().id, "C");
        assert_eq!(pick_tab(&tabs[..2], None).unwrap().id, "B");
        assert_eq!(pick_tab(&tabs, Some("A")).unwrap().id, "A");
        assert_eq!(pick_tab(&tabs, Some("1")).unwrap().id, "B");
        assert!(pick_tab(&tabs, Some("Z")).is_err());
        assert!(pick_tab(&[], None).is_err());
    }

    #[tokio::test]
    async fn attach_target_returns_session() {
        let cdp = FakeCdp {
            reply: json!({"sessionId": "S1"}),
            ..FakeCdp::default()
        };
        assert_eq!(attach_target(&cdp, "A").await.unwrap(), "S1");
    }
}
