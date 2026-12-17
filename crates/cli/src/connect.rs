//! Reaching Chrome: browser WebSocket discovery, tab listing and attaching a `CdpBrowser` to
//! a tab over either transport.

use anyhow::{Context, Result, anyhow, bail};
use bagent_cdp::CdpTransport;
use bagent_core::relay::TabInfo;
use serde::Serialize;
use serde_json::{Value, json};

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Tab {
    pub id: String,
    pub url: String,
    pub title: String,
    /// The browser's focused tab (the extension knows it; direct mode does not).
    pub active: bool,
    /// `agent` (opened by the agent) or `user` (handed over by the user).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub owner: Option<String>,
    /// The agent may switch to it.
    pub allowed: bool,
    /// The tab the agent works in.
    pub current: bool,
    /// What an agent named it (`tab_open name=...`, `tab_rename`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

impl From<TabInfo> for Tab {
    fn from(t: TabInfo) -> Self {
        Self {
            id: t.id.to_string(),
            url: t.url,
            title: t.title,
            active: t.active,
            owner: t.owner,
            allowed: t.allowed,
            current: false,
            name: None,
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
            ..Tab::default()
        })
        .collect())
}

/// Pages the agent cannot or must not drive: browser UI, extensions, devtools and the Web Store
/// (where `chrome.debugger` is refused).
pub fn is_internal(url: &str) -> bool {
    const PREFIXES: [&str; 6] = [
        "chrome://",
        "chrome-extension://",
        "devtools://",
        "edge://",
        "https://chromewebstore.google.com/",
        "https://chrome.google.com/webstore",
    ];
    PREFIXES.iter().any(|p| url.starts_with(p))
}

/// `sel` is a tab id or an index into `tabs`. With none: `preferred` (the tab the user attached
/// from the extension), else the active tab, else the first regular web page, else the first
/// tab; internal pages (`is_internal`) are never chosen this way.
pub fn pick_tab<'a>(
    tabs: &'a [Tab],
    sel: Option<&str>,
    preferred: Option<&str>,
) -> Result<&'a Tab> {
    if let Some(s) = sel {
        if let Some(t) = tabs.iter().find(|t| t.id == s) {
            return Ok(t);
        }
        if let Some(t) = s.parse::<usize>().ok().and_then(|i| tabs.get(i)) {
            return Ok(t);
        }
        bail!("no tab {s:?}; see `druzhe tabs`");
    }
    if tabs.is_empty() {
        bail!("Chrome has no open tabs");
    }
    let usable: Vec<&Tab> = tabs.iter().filter(|t| !is_internal(&t.url)).collect();
    let web = |t: &&&Tab| t.url.starts_with("http") || t.url == "about:blank";
    preferred
        .and_then(|id| usable.iter().find(|t| t.id == id))
        .or_else(|| usable.iter().find(|t| t.active))
        .or_else(|| usable.iter().find(web))
        .or_else(|| usable.first())
        .copied()
        .ok_or_else(|| anyhow!("no tab to attach: only browser pages are open; open a web page"))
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
    use async_trait::async_trait;
    use bagent_cdp::Event;
    use std::sync::Mutex;
    use tokio::sync::broadcast;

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
            ..Tab::default()
        }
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
        assert_eq!(pick_tab(&tabs, None, None).unwrap().id, "C");
        assert_eq!(pick_tab(&tabs[..2], None, None).unwrap().id, "B");
        assert_eq!(pick_tab(&tabs, Some("A"), None).unwrap().id, "A");
        assert_eq!(pick_tab(&tabs, Some("1"), None).unwrap().id, "B");
        assert!(pick_tab(&tabs, Some("Z"), None).is_err());
        assert!(pick_tab(&[], None, None).is_err());
    }

    #[test]
    fn prefers_the_adopted_tab_then_the_active_one() {
        let tabs = [
            tab("1", "https://a.test/", false),
            tab("2", "https://b.test/", true),
            tab("3", "https://c.test/", false),
        ];
        assert_eq!(pick_tab(&tabs, None, Some("3")).unwrap().id, "3");
        // An adopted tab that was closed falls back to the active one.
        assert_eq!(pick_tab(&tabs, None, Some("9")).unwrap().id, "2");
        // An explicit tab wins over the adopted one.
        assert_eq!(pick_tab(&tabs, Some("1"), Some("3")).unwrap().id, "1");
    }

    #[test]
    fn skips_internal_pages_unless_asked_for() {
        let tabs = [
            tab("1", "chrome://extensions/", true),
            tab(
                "2",
                "chrome-extension://llhfaccpifdocjgmhfhknfocfcjblnch/popup.html",
                false,
            ),
            tab("3", "devtools://devtools/bundled/inspector.html", false),
            tab("4", "edge://settings", false),
            tab("5", "https://chromewebstore.google.com/detail/x", false),
            tab("6", "https://chrome.google.com/webstore/detail/x", false),
            tab("7", "https://en.wikipedia.org/wiki/Rust", false),
        ];
        assert_eq!(pick_tab(&tabs, None, None).unwrap().id, "7");
        // Adopting an internal page does not make it a target.
        assert_eq!(pick_tab(&tabs, None, Some("1")).unwrap().id, "7");
        assert_eq!(pick_tab(&tabs, Some("1"), None).unwrap().id, "1");
        let err = pick_tab(&tabs[..6], None, None).unwrap_err();
        assert!(err.to_string().contains("open a web page"), "{err}");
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
