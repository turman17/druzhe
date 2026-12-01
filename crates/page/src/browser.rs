//! `bagent_core::Browser` over one attached page: snapshots through `Page`, actions through
//! `act`, and out-of-process iframes registered from `Target` auto-attach events.

use std::collections::HashSet;
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use async_trait::async_trait;
use bagent_cdp::{CdpTransport, Event};
use bagent_core::{
    ActOutcome, Action, Browser, Error, Locator, Postcondition, Result, Snapshot, SnapshotOpts,
    Target, WaitCond,
};
use serde_json::json;
use tokio::sync::broadcast;
use tokio::task::JoinHandle;
use tokio::time::{Instant, sleep};

use crate::act::{self, ContextCache, Frames, Oopif};
use crate::overlay::{self, Overlay};
use crate::page::Page;
use crate::read::{tidy, truncate};
use crate::resolve::ResolvedNode;

/// Text returned by `read_text`, in characters.
pub const READ_MAX_CHARS: usize = 20_000;
/// Default limit for `Wait { Until }` and `Wait { Idle }`.
pub const WAIT_TIMEOUT: Duration = Duration::from_secs(15);
const UNTIL_POLL: Duration = Duration::from_millis(100);

const AUTO_ATTACH: &str = "Target.setAutoAttach";

struct State {
    page: Page,
    /// Frame ids last registered on `page`, to unregister detached ones.
    synced: HashSet<String>,
    contexts: ContextCache,
    overlay: Option<Overlay>,
}

/// A `Browser` for one page target. Holds the page behind a lock so actions and snapshots run
/// one at a time, as a user would.
pub struct CdpBrowser {
    cdp: Arc<dyn CdpTransport>,
    top: String,
    oopifs: Arc<Mutex<Frames>>,
    state: tokio::sync::Mutex<State>,
    watcher: JoinHandle<()>,
}

impl Drop for CdpBrowser {
    fn drop(&mut self) {
        self.watcher.abort();
    }
}

fn auto_attach_params() -> serde_json::Value {
    json!({"autoAttach": true, "waitForDebuggerOnStart": false, "flatten": true})
}

/// Registers iframe targets attached under a known session and drops detached ones.
async fn watch(
    cdp: Arc<dyn CdpTransport>,
    mut events: broadcast::Receiver<Event>,
    frames: Weak<Mutex<Frames>>,
) {
    loop {
        let e = match events.recv().await {
            Ok(e) => e,
            Err(broadcast::error::RecvError::Lagged(_)) => continue,
            Err(broadcast::error::RecvError::Closed) => return,
        };
        let Some(frames) = frames.upgrade() else {
            return;
        };
        match e.method.as_str() {
            "Target.attachedToTarget" if e.params["targetInfo"]["type"] == "iframe" => {
                let (Some(parent), Some(session), Some(frame_id)) = (
                    e.session_id.clone(),
                    e.params["sessionId"].as_str(),
                    e.params["targetInfo"]["targetId"].as_str(),
                ) else {
                    continue;
                };
                {
                    let mut f = frames.lock().unwrap();
                    if parent != f.top && !f.oopifs.contains_key(&parent) {
                        continue;
                    }
                    f.oopifs.insert(
                        session.to_string(),
                        Oopif {
                            parent,
                            frame_id: frame_id.to_string(),
                        },
                    );
                }
                let s = Some(session);
                // Nested OOPIFs attach under this session; enabling may fail if it detaches.
                let _ = cdp.send(s, AUTO_ATTACH, auto_attach_params()).await;
                for m in [
                    "Page.enable",
                    "DOM.enable",
                    "Runtime.runIfWaitingForDebugger",
                ] {
                    let _ = cdp.send(s, m, json!({})).await;
                }
            }
            "Target.detachedFromTarget" => {
                if let Some(s) = e.params["sessionId"].as_str() {
                    frames.lock().unwrap().oopifs.remove(s);
                }
            }
            _ => {}
        }
    }
}

impl CdpBrowser {
    /// Attaches to the page target whose flat session is `session`: enables the domains actions
    /// need and auto-attaches out-of-process iframes. Must run inside a tokio runtime.
    pub async fn attach(cdp: Arc<dyn CdpTransport>, session: impl Into<String>) -> Result<Self> {
        let top = session.into();
        let oopifs = Arc::new(Mutex::new(Frames::new(top.clone())));
        // Subscribe before auto-attach so existing iframes' attach events are seen.
        let watcher = tokio::spawn(watch(cdp.clone(), cdp.events(), Arc::downgrade(&oopifs)));
        let s = Some(top.as_str());
        for m in ["Page.enable", "DOM.enable", "Runtime.enable"] {
            cdp.send(s, m, json!({})).await?;
        }
        cdp.send(s, AUTO_ATTACH, auto_attach_params()).await?;
        Ok(Self {
            state: tokio::sync::Mutex::new(State {
                page: Page::new(cdp.clone(), top.clone()),
                synced: HashSet::new(),
                contexts: ContextCache::new(),
                overlay: None,
            }),
            cdp,
            top,
            oopifs,
            watcher,
        })
    }

    pub fn session(&self) -> &str {
        &self.top
    }

    /// Shows or hides the activity overlay on this page and every document it loads next.
    pub async fn set_overlay(&self, on: bool) -> Result<()> {
        let mut st = self.state.lock().await;
        match (on, st.overlay.take()) {
            (true, None) => st.overlay = Some(Overlay::enable(self.cdp.as_ref(), &self.top).await?),
            (false, Some(o)) => o.disable(self.cdp.as_ref(), &self.top).await?,
            (_, o) => st.overlay = o,
        }
        Ok(())
    }

    /// Current frames; also registers new and drops detached OOPIF sessions on the page.
    fn frames(&self, st: &mut State) -> Frames {
        let frames = self.oopifs.lock().unwrap().clone();
        let now: HashSet<String> = frames.oopifs.values().map(|o| o.frame_id.clone()).collect();
        for gone in st.synced.difference(&now) {
            st.page.set_frame_session(gone, None);
        }
        for (s, o) in &frames.oopifs {
            st.page.set_frame_session(&o.frame_id, Some(s.clone()));
        }
        st.synced = now;
        frames
    }

    async fn resolve(&self, st: &mut State, frames: &Frames, t: &Target) -> Result<ResolvedNode> {
        match t {
            Target::Ref(r) => st.page.resolve(*r).await,
            Target::Locator(l) => {
                act::locate_unique(self.cdp.as_ref(), frames, &mut st.contexts, l).await
            }
        }
    }

    async fn url_now(&self) -> Result<String> {
        let r = self
            .cdp
            .send(
                Some(&self.top),
                "Runtime.evaluate",
                json!({"expression": "location.href", "returnByValue": true}),
            )
            .await?;
        Ok(r["result"]["value"]
            .as_str()
            .unwrap_or_default()
            .to_string())
    }

    async fn run(&self, st: &mut State, frames: &Frames, action: &Action) -> Result<()> {
        let cdp = self.cdp.as_ref();
        let target = match action.target() {
            Some(t) => Some(self.resolve(st, frames, t).await?),
            None => None,
        };
        let node = || target.as_ref().expect("action has a target");
        if let Some(o) = &st.overlay {
            let name = overlay::target_name(st.page.refs(), action.target());
            let caption = overlay::caption(action, name.as_deref());
            o.before(cdp, &self.top, target.as_ref(), &caption).await;
        }
        let r = match action {
            Action::Navigate { url } => act::navigate(cdp, &self.top, url).await,
            Action::Click { .. } => act::click(cdp, frames, node()).await,
            Action::Fill { value, .. } => act::fill(cdp, frames, node(), value).await,
            Action::Type { text, .. } => act::type_into(cdp, frames, node(), text).await,
            Action::Select { values, .. } => act::select(cdp, node(), values).await,
            Action::Check { checked, .. } => act::check(cdp, frames, node(), *checked).await,
            Action::Upload { paths, .. } => act::upload(cdp, node(), paths).await,
            Action::Press { key } => act::press(cdp, &self.top, key).await,
            Action::Scroll { dx, dy, .. } => {
                act::scroll(cdp, frames, target.as_ref(), *dx, *dy).await
            }
            Action::Wait { cond } => self.wait(st, frames, cond).await,
        };
        if let (Some(o), Action::Click { .. }, Ok(())) = (&st.overlay, action, &r) {
            o.clicked(cdp, &self.top).await;
        }
        r
    }

    async fn wait(&self, st: &mut State, frames: &Frames, cond: &WaitCond) -> Result<()> {
        match cond {
            WaitCond::Ms(ms) => {
                sleep(Duration::from_millis(*ms)).await;
                Ok(())
            }
            WaitCond::Load => act::wait_load(self.cdp.as_ref(), &self.top, act::NAV_TIMEOUT).await,
            WaitCond::Idle => act::wait_idle(self.cdp.as_ref(), &self.top, WAIT_TIMEOUT).await,
            WaitCond::Until(p) => {
                let deadline = Instant::now() + WAIT_TIMEOUT;
                loop {
                    let last = match self.holds(st, frames, p).await {
                        Ok(true) => return Ok(()),
                        Ok(false) => None,
                        Err(e) => Some(e),
                    };
                    if Instant::now() >= deadline {
                        let why = last
                            .map(|e| format!(" (last error: {e})"))
                            .unwrap_or_default();
                        return Err(Error::Timeout(format!(
                            "{} did not hold within {}s{why}",
                            serde_json::to_string(p)?,
                            WAIT_TIMEOUT.as_secs()
                        )));
                    }
                    sleep(UNTIL_POLL).await;
                }
            }
        }
    }

    async fn count(&self, st: &mut State, frames: &Frames, l: &Locator) -> Result<usize> {
        Ok(
            act::locate_all(self.cdp.as_ref(), frames, &mut st.contexts, l)
                .await?
                .len(),
        )
    }

    async fn holds(&self, st: &mut State, frames: &Frames, p: &Postcondition) -> Result<bool> {
        let norm = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ");
        Ok(match p {
            Postcondition::UrlMatches(pat) => act::glob_match(pat, &self.url_now().await?),
            Postcondition::ElementPresent(l) => self.count(st, frames, l).await? > 0,
            Postcondition::ElementAbsent(l) => self.count(st, frames, l).await? == 0,
            Postcondition::TextContains { target, text } => {
                let have = match target {
                    Some(l) => {
                        let n = act::locate_unique(self.cdp.as_ref(), frames, &mut st.contexts, l)
                            .await?;
                        self.node_text(&n).await?
                    }
                    None => st.page.read_text(None, usize::MAX).await?,
                };
                norm(&have).contains(&norm(text))
            }
            Postcondition::ValueEquals { target, value } => {
                let n =
                    match act::locate_unique(self.cdp.as_ref(), frames, &mut st.contexts, target)
                        .await
                    {
                        Ok(n) => n,
                        Err(Error::NotFound(_)) => return Ok(false),
                        Err(e) => return Err(e),
                    };
                let v = self
                    .call_value(
                        &n,
                        "function() { return this.isContentEditable ? this.innerText \
                         : ('value' in this ? String(this.value) : this.textContent); }",
                    )
                    .await?;
                v.as_str().map(str::trim) == Some(value.trim())
            }
            Postcondition::Any(ps) => {
                for p in ps {
                    if Box::pin(self.holds(st, frames, p)).await? {
                        return Ok(true);
                    }
                }
                false
            }
            Postcondition::All(ps) => {
                for p in ps {
                    if !Box::pin(self.holds(st, frames, p)).await? {
                        return Ok(false);
                    }
                }
                true
            }
        })
    }

    async fn call_value(&self, n: &ResolvedNode, func: &str) -> Result<serde_json::Value> {
        let r = self
            .cdp
            .send(
                Some(&n.session),
                "Runtime.callFunctionOn",
                json!({"objectId": n.object_id, "functionDeclaration": func, "returnByValue": true}),
            )
            .await?;
        Ok(r["result"]["value"].clone())
    }

    async fn node_text(&self, n: &ResolvedNode) -> Result<String> {
        let v = self
            .call_value(n, "function() { return this.innerText; }")
            .await?;
        Ok(v.as_str().unwrap_or_default().to_string())
    }

    async fn release(&self, frames: &Frames) {
        let mut sessions = vec![frames.top.as_str()];
        sessions.extend(frames.oopifs.keys().map(|s| s.as_str()));
        act::release(self.cdp.as_ref(), &sessions).await;
    }
}

#[async_trait]
impl Browser for CdpBrowser {
    async fn snapshot(&self, opts: &SnapshotOpts) -> Result<Snapshot> {
        let mut st = self.state.lock().await;
        self.frames(&mut st);
        st.page.snapshot(opts).await
    }

    async fn act(&self, action: &Action) -> Result<ActOutcome> {
        let mut st = self.state.lock().await;
        let frames = self.frames(&mut st);
        let cdp = self.cdp.as_ref();
        let (frame_id, before) = act::top_frame(cdp, &self.top).await?;
        let mut events = cdp.events();
        let r = self.run(&mut st, &frames, action).await;
        if r.is_ok() && !matches!(action, Action::Navigate { .. } | Action::Wait { .. }) {
            act::settle(&mut events, &self.top, &frame_id).await?;
        }
        self.release(&frames).await;
        r?;
        let (_, after) = act::top_frame(cdp, &self.top).await?;
        Ok(ActOutcome {
            url: self.url_now().await?,
            navigated: after != before,
        })
    }

    async fn read_text(&self, scope: Option<&Target>) -> Result<String> {
        let mut st = self.state.lock().await;
        let frames = self.frames(&mut st);
        let Some(t) = scope else {
            return st.page.read_text(None, READ_MAX_CHARS).await;
        };
        let n = self.resolve(&mut st, &frames, t).await;
        let text = match n {
            Ok(n) => self.node_text(&n).await,
            Err(e) => Err(e),
        };
        self.release(&frames).await;
        Ok(truncate(&tidy(&text?), READ_MAX_CHARS))
    }

    async fn url(&self) -> Result<String> {
        self.url_now().await
    }

    async fn check(&self, cond: &Postcondition) -> Result<bool> {
        let mut st = self.state.lock().await;
        let frames = self.frames(&mut st);
        let r = self.holds(&mut st, &frames, cond).await;
        self.release(&frames).await;
        r
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::act::fake::Fake;
    use bagent_core::Ref;

    fn fake_page() -> Arc<Fake> {
        Arc::new(Fake::new(|_, m, p| match m {
            "Page.getFrameTree" => Ok(
                json!({"frameTree": {"frame": {"id": "TOP", "url": "https://a.test/x", "loaderId": "L"}}}),
            ),
            "Runtime.evaluate" if p["expression"] == "location.href" => {
                Ok(json!({"result": {"value": "https://a.test/x"}}))
            }
            _ => Ok(json!({})),
        }))
    }

    #[tokio::test]
    async fn attach_enables_auto_attach_on_the_page_session() {
        let f = fake_page();
        let _b = CdpBrowser::attach(f.clone(), "T").await.unwrap();
        let a = f.calls(AUTO_ATTACH);
        assert_eq!(a[0].0.as_deref(), Some("T"));
        assert_eq!(a[0].1["flatten"], true);
    }

    #[tokio::test]
    async fn oopif_attach_and_detach_are_tracked() {
        let f = fake_page();
        let b = CdpBrowser::attach(f.clone(), "T").await.unwrap();
        let attach = |parent: &str, s: &str, t: &str, kind: &str| Event {
            session_id: Some(parent.into()),
            method: "Target.attachedToTarget".into(),
            params: json!({"sessionId": s, "targetInfo": {"targetId": t, "type": kind}}),
        };
        f.events.send(attach("T", "S1", "F1", "iframe")).unwrap();
        f.events.send(attach("S1", "S2", "F2", "iframe")).unwrap();
        f.events.send(attach("T", "W", "X", "worker")).unwrap();
        f.events
            .send(attach("OTHER", "S9", "F9", "iframe"))
            .unwrap();
        for _ in 0..100 {
            if b.oopifs.lock().unwrap().oopifs.len() == 2 {
                break;
            }
            sleep(Duration::from_millis(5)).await;
        }
        let fr = b.oopifs.lock().unwrap().clone();
        assert_eq!(
            fr.oopifs["S1"],
            Oopif {
                parent: "T".into(),
                frame_id: "F1".into()
            }
        );
        assert_eq!(fr.oopifs["S2"].parent, "S1");
        assert_eq!(fr.oopifs.len(), 2);
        assert!(
            f.calls(AUTO_ATTACH)
                .iter()
                .any(|(s, _)| s.as_deref() == Some("S1"))
        );

        f.events
            .send(Event {
                session_id: Some("T".into()),
                method: "Target.detachedFromTarget".into(),
                params: json!({"sessionId": "S1"}),
            })
            .unwrap();
        for _ in 0..100 {
            if b.oopifs.lock().unwrap().oopifs.len() == 1 {
                break;
            }
            sleep(Duration::from_millis(5)).await;
        }
        assert!(!b.oopifs.lock().unwrap().oopifs.contains_key("S1"));
    }

    #[tokio::test]
    async fn act_reports_url_and_no_navigation() {
        let f = fake_page();
        let b = CdpBrowser::attach(f.clone(), "T").await.unwrap();
        let out = b.act(&Action::Press { key: "Tab".into() }).await.unwrap();
        assert_eq!(
            out,
            ActOutcome {
                url: "https://a.test/x".into(),
                navigated: false
            }
        );
        assert_eq!(f.calls("Input.dispatchKeyEvent").len(), 2);
    }

    #[tokio::test]
    async fn unknown_ref_fails_before_any_input() {
        let f = fake_page();
        let b = CdpBrowser::attach(f.clone(), "T").await.unwrap();
        let e = b
            .act(&Action::Click {
                target: Ref(3).into(),
            })
            .await
            .unwrap_err();
        assert!(e.to_string().contains("unknown ref"), "{e}");
        assert!(f.calls("Input.dispatchMouseEvent").is_empty());
    }

    #[tokio::test]
    async fn url_postconditions_compose() {
        let f = fake_page();
        let b = CdpBrowser::attach(f, "T").await.unwrap();
        let yes = Postcondition::UrlMatches("*/x".into());
        let no = Postcondition::UrlMatches("*/y".into());
        assert!(b.check(&yes).await.unwrap());
        assert!(!b.check(&no).await.unwrap());
        assert!(
            b.check(&Postcondition::Any(vec![no.clone(), yes.clone()]))
                .await
                .unwrap()
        );
        assert!(!b.check(&Postcondition::All(vec![yes, no])).await.unwrap());
    }
}
