//! `bagent_core::Browser` over one attached page: snapshots through `Page`, actions through
//! `act`, and out-of-process iframes registered from `Target` auto-attach events.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::Duration;

use async_trait::async_trait;
use bagent_cdp::{CdpTransport, Event};
use bagent_core::{
    ActOutcome, Action, Browser, Effects, Element, Error, Hold, Locator, Postcondition, Result,
    Snapshot, SnapshotOpts, Target, WaitCond,
};
use serde_json::json;
use tokio::sync::broadcast;
use tokio::task::JoinHandle;
use tokio::time::{Instant, sleep};

use crate::act::{self, ContextCache, Frames, Held, Holding, Oopif};
use crate::dialogs::{self, Dialogs};
use crate::effects;
use crate::overlay::{self, Overlay};
use crate::page::Page;
use crate::read::{tidy, truncate};
use crate::resolve::ResolvedNode;

/// Text returned by `read_text`, in characters.
pub const READ_MAX_CHARS: usize = 20_000;
/// Default limit for `Wait { Until }` and `Wait { Idle }`.
pub const WAIT_TIMEOUT: Duration = Duration::from_secs(15);
const UNTIL_POLL: Duration = Duration::from_millis(100);
/// Longest `Ms` wait that sleeps its full length; longer ones end when the page is idle.
const SHORT_PAUSE_MS: u64 = 1000;

const AUTO_ATTACH: &str = "Target.setAutoAttach";
const FOCUS_EMULATION: &str = "Emulation.setFocusEmulationEnabled";
/// How long an action looks for a target that is not on the page yet.
const FIND_WAIT: Duration = Duration::from_secs(5);
const FIND_POLL: Duration = Duration::from_millis(250);
/// How often a wait looks at `halt`, and how long a Stop waits for an action to let go.
const HALT_POLL: Duration = Duration::from_millis(50);
const HALT_LOCK_WAIT: Duration = Duration::from_secs(3);
/// What an action reports when the user's Stop ended it.
const HALTED: &str = "stopped: the user pressed Stop";

tokio::task_local! {
    /// The Stop flag of the task the actions run for (see [`halting`]).
    static HALT: Arc<AtomicBool>;
}

/// Runs `work` with `halt` as the Stop flag of the actions it makes: once it is set (the user
/// pressed Stop for that task), their waits end at once: looking for a target, a `wait`, a
/// navigation's load and the settle after an action. What already reached the page stays done.
/// Actions outside it are never halted.
pub async fn halting<F: std::future::Future>(halt: Arc<AtomicBool>, work: F) -> F::Output {
    HALT.scope(halt, work).await
}

/// The Stop flag of the task being served (see [`halting`]).
fn halt_flag() -> Arc<AtomicBool> {
    HALT.try_with(Clone::clone).unwrap_or_default()
}

/// Resolves once `halt` is set.
async fn halted(halt: &AtomicBool) {
    while !halt.load(Ordering::SeqCst) {
        sleep(HALT_POLL).await;
    }
}

/// Nothing matches the target right now, which waiting may change; not an ambiguous match or
/// a ref from a page that is gone.
fn not_there_yet(e: &Error) -> bool {
    matches!(e, Error::NotFound(m)
        if m.starts_with("no element matches") || m.ends_with("element on the page any more"))
}

/// The directories uploads may read from, shared between pages and their owner.
pub type UploadDirs = Arc<std::sync::RwLock<Vec<PathBuf>>>;

struct State {
    page: Page,
    /// Frame ids last registered on `page`, to unregister detached ones.
    synced: HashSet<String>,
    contexts: ContextCache,
    overlay: Option<Overlay>,
    /// Directories uploads may read from; empty rejects every upload. Shared, so the owner's
    /// changes apply at the next upload.
    upload_dirs: UploadDirs,
    /// Never bring this tab to the front (`Frames::quiet`). Shared, so the owner's change
    /// applies at the next action.
    quiet: Arc<AtomicBool>,
}

/// A `Browser` for one page target. Holds the page behind a lock so actions and snapshots run
/// one at a time, as a user would.
pub struct CdpBrowser {
    cdp: Arc<dyn CdpTransport>,
    /// `None` when the page is the root of the transport (a `chrome.debugger` tab via the
    /// extension relay), which takes commands and emits events without a session id.
    top: Option<String>,
    oopifs: Arc<Mutex<Frames>>,
    state: tokio::sync::Mutex<State>,
    /// Answers the page's dialogs, from the watcher, so none freezes the tab.
    dialogs: Arc<Dialogs>,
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

fn lock(frames: &Mutex<Frames>) -> MutexGuard<'_, Frames> {
    frames.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Turns on auto-attach for nested OOPIFs and the domains actions need in a new iframe session.
async fn enable_oopif(cdp: &dyn CdpTransport, session: &str) {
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
    // Focus emulation on the page does not reach a frame in another process: in a background
    // tab its type-aheads would close on blur.
    let _ = cdp
        .send(s, FOCUS_EMULATION, json!({ "enabled": true }))
        .await;
}

/// Registers iframe targets attached under a known session and drops detached ones. Missed
/// events (a lagged receiver) trigger a resync from `Target.getTargets`.
async fn watch(
    cdp: Arc<dyn CdpTransport>,
    mut events: broadcast::Receiver<Event>,
    frames: Weak<Mutex<Frames>>,
    dialogs: Arc<Dialogs>,
) {
    loop {
        let e = match events.recv().await {
            Ok(e) => e,
            Err(broadcast::error::RecvError::Lagged(_)) => {
                let Some(frames) = frames.upgrade() else {
                    return;
                };
                resync(cdp.as_ref(), &frames).await;
                continue;
            }
            Err(broadcast::error::RecvError::Closed) => return,
        };
        let Some(frames) = frames.upgrade() else {
            return;
        };
        match e.method.as_str() {
            "Page.javascriptDialogOpening" => {
                dialogs
                    .answer(cdp.as_ref(), e.session_id.as_deref(), &e.params)
                    .await;
            }
            "Target.attachedToTarget" if e.params["targetInfo"]["type"] == "iframe" => {
                let parent = e.session_id.clone();
                let (Some(session), Some(frame_id)) = (
                    e.params["sessionId"].as_str(),
                    e.params["targetInfo"]["targetId"].as_str(),
                ) else {
                    continue;
                };
                {
                    let mut f = lock(&frames);
                    let known = parent == f.top
                        || parent.as_deref().is_some_and(|p| f.oopifs.contains_key(p));
                    // A resync may have registered it already, with its real parent.
                    if !known || f.oopifs.contains_key(session) {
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
                enable_oopif(cdp.as_ref(), session).await;
            }
            "Target.detachedFromTarget" => {
                if let Some(s) = e.params["sessionId"].as_str() {
                    lock(&frames).oopifs.remove(s);
                }
            }
            _ => {}
        }
    }
}

/// Rebuilds the OOPIF sessions after missed `Target` events: drops sessions whose iframe target
/// is gone and attaches iframe targets owned by one of the page's sessions but not registered.
async fn resync(cdp: &dyn CdpTransport, frames: &Mutex<Frames>) {
    let snapshot = lock(frames).clone();
    let Ok(r) = cdp
        .send(snapshot.top.as_deref(), "Target.getTargets", json!({}))
        .await
    else {
        return;
    };
    let live: HashSet<&str> = r["targetInfos"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|t| t["type"] == "iframe")
        .filter_map(|t| t["targetId"].as_str())
        .collect();
    lock(frames)
        .oopifs
        .retain(|_, o| live.contains(o.frame_id.as_str()));
    for frame_id in live {
        let f = lock(frames).clone();
        if f.session_of(frame_id).is_some() {
            continue;
        }
        // The parent is the session that owns the <iframe>; other tabs' frames have none here.
        let mut parent = None;
        let mut hosts = vec![f.top.as_deref()];
        hosts.extend(f.oopifs.keys().map(|s| Some(s.as_str())));
        for h in hosts {
            if cdp
                .send(h, "DOM.getFrameOwner", json!({ "frameId": frame_id }))
                .await
                .is_ok()
            {
                parent = Some(h);
                break;
            }
        }
        let Some(parent) = parent else { continue };
        let Ok(a) = cdp
            .send(
                parent,
                "Target.attachToTarget",
                json!({"targetId": frame_id, "flatten": true}),
            )
            .await
        else {
            continue;
        };
        let Some(session) = a["sessionId"].as_str() else {
            continue;
        };
        lock(frames).oopifs.insert(
            session.to_string(),
            Oopif {
                parent: parent.map(str::to_string),
                frame_id: frame_id.to_string(),
            },
        );
        enable_oopif(cdp, session).await;
    }
}

impl CdpBrowser {
    /// Attaches to the page target whose flat session is `session` (`None` when the transport's
    /// root is the page): enables the domains actions need and auto-attaches out-of-process
    /// iframes. Must run inside a tokio runtime.
    pub async fn attach(cdp: Arc<dyn CdpTransport>, session: Option<&str>) -> Result<Self> {
        let top = session.map(str::to_string);
        let oopifs = Arc::new(Mutex::new(Frames::new(session)));
        // Subscribe before auto-attach so existing iframes' attach events are seen.
        let dialogs = Arc::new(Dialogs::default());
        let watcher = tokio::spawn(watch(
            cdp.clone(),
            cdp.events(),
            Arc::downgrade(&oopifs),
            dialogs.clone(),
        ));
        let s = session;
        // Network events are on only while an action runs (see `act`): left on, a busy page
        // streams thousands of them through the extension link.
        for m in ["Page.enable", "DOM.enable", "Runtime.enable"] {
            cdp.send(s, m, json!({})).await?;
        }
        // A tab behind the user's is never focused: type-aheads and menus that close on blur
        // would close before a click lands. The page acts as if focused; best effort.
        let _ = cdp
            .send(s, FOCUS_EMULATION, json!({ "enabled": true }))
            .await;
        cdp.send(s, AUTO_ATTACH, auto_attach_params()).await?;
        Ok(Self {
            state: tokio::sync::Mutex::new(State {
                page: Page::new(cdp.clone(), top.clone()),
                synced: HashSet::new(),
                contexts: ContextCache::new(),
                overlay: None,
                upload_dirs: UploadDirs::default(),
                quiet: Arc::default(),
            }),
            cdp,
            top,
            oopifs,
            dialogs,
            watcher,
        })
    }

    pub fn session(&self) -> Option<&str> {
        self.top.as_deref()
    }

    /// Sets the directories `Upload` may read files from. Files are checked after resolving
    /// symlinks, so a link inside an allowed directory can't point outside it.
    pub async fn set_upload_dirs(&self, dirs: Vec<PathBuf>) {
        self.share_upload_dirs(Arc::new(std::sync::RwLock::new(dirs)))
            .await;
    }

    /// Like `set_upload_dirs`, but reads `dirs` at each upload: whoever holds it can change
    /// the list for every page at once.
    pub async fn share_upload_dirs(&self, dirs: UploadDirs) {
        self.state.lock().await.upload_dirs = dirs;
    }

    /// Waits for a page just opened in a new tab to load; see [`act::wait_opened`].
    pub async fn wait_opened(&self) {
        act::wait_opened(self.cdp.as_ref(), self.top.as_deref()).await;
    }

    /// While `quiet` is on, actions never bring this tab to the front, even in a hidden tab
    /// whose element stays off-screen (it then fails, telling the agent, instead of raising
    /// Chrome). Whoever holds `quiet` switches it for every page at once.
    pub async fn share_quiet(&self, quiet: Arc<AtomicBool>) {
        self.state.lock().await.quiet = quiet;
    }

    /// Tells the overlay (if on) that Druzhe stopped at the user's request. An action in
    /// progress ends its waits on its Stop flag first (see [`halting`]), so this waits for it at most a few seconds.
    pub async fn overlay_stopped(&self) {
        let Ok(st) = tokio::time::timeout(HALT_LOCK_WAIT, self.state.lock()).await else {
            return;
        };
        if let Some(o) = &st.overlay {
            o.stopped(self.cdp.as_ref(), self.top.as_deref()).await;
        }
    }

    /// Shows or hides the activity overlay on this page and every document it loads next.
    pub async fn set_overlay(&self, on: bool) -> Result<()> {
        let mut st = self.state.lock().await;
        match (on, st.overlay.take()) {
            (true, None) => {
                st.overlay = Some(Overlay::enable(self.cdp.as_ref(), self.top.as_deref()).await?)
            }
            (false, Some(o)) => o.disable(self.cdp.as_ref(), self.top.as_deref()).await?,
            (_, o) => st.overlay = o,
        }
        Ok(())
    }

    /// Presses of the overlay dock's Stop on this page, from now on.
    pub fn dock_stops(&self) -> overlay::DockStops {
        overlay::DockStops::new(self.cdp.as_ref(), self.top.as_deref())
    }

    /// Shows (`Some`) or ends (`None`) the overlay's "waiting for you" state; a no-op without the
    /// overlay.
    pub async fn overlay_waiting(&self, caption: Option<&str>) {
        let st = self.state.lock().await;
        if let Some(o) = &st.overlay {
            o.waiting(self.cdp.as_ref(), self.top.as_deref(), caption)
                .await;
        }
    }

    /// Current frames; also registers new and drops detached OOPIF sessions on the page.
    fn frames(&self, st: &mut State) -> Frames {
        let mut frames = lock(&self.oopifs).clone();
        frames.quiet = st.quiet.load(Ordering::Relaxed);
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

    /// The target's live node. One not on the page yet (still loading, or briefly gone while
    /// the page re-renders) is looked for again until `FIND_WAIT`; a navigated-away ref or an
    /// ambiguous match fails at once, since guessing could act on the wrong element.
    async fn resolve(&self, st: &mut State, frames: &Frames, t: &Target) -> Result<ResolvedNode> {
        let deadline = Instant::now() + FIND_WAIT;
        loop {
            let r = match t {
                Target::Ref(r) => st.page.resolve(*r).await,
                Target::Locator(l) => {
                    act::locate_unique(self.cdp.as_ref(), frames, &mut st.contexts, l).await
                }
            };
            match r {
                Err(_) if halt_flag().load(Ordering::SeqCst) => {
                    return Err(Error::Refused(HALTED.into()));
                }
                Err(e) if not_there_yet(&e) && Instant::now() < deadline => sleep(FIND_POLL).await,
                r => return r,
            }
        }
    }

    async fn url_now(&self) -> Result<String> {
        let r = self
            .cdp
            .send(
                self.top.as_deref(),
                "Runtime.evaluate",
                json!({"expression": "location.href", "returnByValue": true}),
            )
            .await?;
        Ok(r["result"]["value"]
            .as_str()
            .unwrap_or_default()
            .to_string())
    }

    /// Runs `action`; `Ok(Some(note))` when it continued without fully finishing.
    async fn run(
        &self,
        st: &mut State,
        frames: &Frames,
        action: &Action,
    ) -> Result<Option<String>> {
        let cdp = self.cdp.as_ref();
        let target = match action.target() {
            Some(t) => Some(self.resolve(st, frames, t).await?),
            None => None,
        };
        let node = || {
            target
                .as_ref()
                .ok_or_else(|| Error::Other("this action needs a target".into()))
        };
        if let Some(o) = &st.overlay {
            let name = overlay::target_name(st.page.refs(), action.target());
            let caption = overlay::caption(action, name.as_deref());
            o.before(cdp, frames, target.as_ref(), &caption).await;
        }
        let halt = halt_flag();
        if let Action::Wait { cond } = action {
            return tokio::select! {
                r = self.wait(st, frames, cond) => r,
                () = halted(&halt) => Err(Error::Refused(HALTED.into())),
            };
        }
        let r = match action {
            // Only stops waiting for the load: the navigation itself is Chrome's.
            Action::Navigate { url } => tokio::select! {
                r = act::navigate(cdp, self.top.as_deref(), url) => r,
                () = halted(&halt) => Err(Error::Refused(HALTED.into())),
            },
            Action::Click { .. } => act::click(cdp, frames, node()?).await,
            Action::Fill { value, .. } => act::fill(cdp, frames, node()?, value).await,
            Action::Type { text, .. } => act::type_into(cdp, frames, node()?, text).await,
            Action::Select { values, .. } => act::select(cdp, node()?, values).await,
            Action::Check { checked, .. } => act::check(cdp, frames, node()?, *checked).await,
            Action::Upload { paths, .. } => {
                let dirs = st
                    .upload_dirs
                    .read()
                    .unwrap_or_else(PoisonError::into_inner)
                    .clone();
                act::upload(cdp, frames, node()?, paths, &dirs).await
            }
            Action::Press { key } => act::press(cdp, self.top.as_deref(), key).await,
            Action::Scroll { dx, dy, .. } => {
                act::scroll(cdp, frames, target.as_ref(), *dx, *dy).await
            }
            // A page acts inside one tab; the service runs tab actions.
            Action::Wait { .. }
            | Action::OpenTab { .. }
            | Action::SwitchTab { .. }
            | Action::CloseTab { .. } => Err(Error::Other(
                "tab actions run in the service, not on a page".into(),
            )),
        };
        if let (Some(o), Action::Click { .. }, Ok(())) = (&st.overlay, action, &r) {
            o.clicked(cdp, self.top.as_deref()).await;
        }
        r.map(|()| None)
    }

    async fn wait(
        &self,
        st: &mut State,
        frames: &Frames,
        cond: &WaitCond,
    ) -> Result<Option<String>> {
        match cond {
            // A short pause is kept as asked (animations). A long one is a guess at how long the
            // page takes, so it ends once the page is idle; it never runs longer than asked.
            WaitCond::Ms(ms) if *ms <= SHORT_PAUSE_MS => {
                sleep(Duration::from_millis(*ms)).await;
                Ok(None)
            }
            WaitCond::Ms(ms) => {
                act::wait_idle(
                    self.cdp.as_ref(),
                    self.top.as_deref(),
                    Duration::from_millis(*ms),
                )
                .await?;
                Ok(None)
            }
            WaitCond::Load => {
                act::wait_load(self.cdp.as_ref(), self.top.as_deref(), act::NAV_TIMEOUT)
                    .await
                    .map(|()| None)
            }
            WaitCond::Idle => {
                act::wait_idle(self.cdp.as_ref(), self.top.as_deref(), act::IDLE_CAP).await
            }
            WaitCond::Until(p) => {
                let deadline = Instant::now() + WAIT_TIMEOUT;
                loop {
                    let last = match self.holds(st, frames, p).await {
                        Ok(true) => return Ok(None),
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
                n.session.as_deref(),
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

    /// `act`, holding what it sends for `hold` when given (`Browser::act_holding`).
    /// `Ok(None)`: requests could not be intercepted, nothing ran.
    async fn act_with(
        &self,
        action: &Action,
        hold: Option<&dyn Hold>,
    ) -> Result<Option<ActOutcome>> {
        let mut st = self.state.lock().await;
        let frames = self.frames(&mut st);
        let cdp = self.cdp.as_ref();
        // Only navigating again right after being warned leaves a page that asked to stay.
        let navigating = matches!(action, Action::Navigate { .. });
        if !navigating {
            self.dialogs.keep_page();
        }
        let stayed = self.dialogs.stayed.notified();
        tokio::pin!(stayed);
        stayed.as_mut().enable();
        let (frame_id, before) = act::top_frame(cdp, self.top.as_deref()).await?;
        let mut events = cdp.events();
        let mut requests = cdp.events();
        let mut sessions = vec![frames.top.clone()];
        sessions.extend(frames.oopifs.keys().cloned().map(Some));
        let top = self.top.as_deref();
        let mut holding = match hold {
            Some(hold) => {
                let paused = cdp.events();
                let Ok(h) = Holding::start(self.cdp.clone(), sessions.clone()).await else {
                    return Ok(None);
                };
                let mut paused = paused;
                if let Err(e) = hold.starting() {
                    h.finish(&mut paused).await?;
                    return Err(e);
                }
                Some((h, paused, hold))
            }
            None => None,
        };
        // Requests the action sends are its observed effects.
        cdp.send(top, "Network.enable", json!({})).await?;
        let mut quiet = holding.as_ref().map(|(h, _, _)| h.quiet());
        let halt = halt_flag();
        let work = async {
            let r = self.run(&mut st, &frames, action).await;
            if r.is_err() || matches!(action, Action::Navigate { .. } | Action::Wait { .. }) {
                return r;
            }
            loop {
                // The page acts on the user's answer (a held post, then a redirect): settle
                // after it, and again if a question opened while settling.
                if let Some(q) = &mut quiet {
                    q.wait().await;
                }
                // The action already ran: a Stop only ends the wait for the page after it.
                let settled = async {
                    let r = act::settle(cdp, &mut events, top, &frame_id, &before).await;
                    act::dom_quiet(cdp, top).await;
                    r
                };
                let r = tokio::select! {
                    r = settled => r,
                    () = halted(&halt) => {
                        return Ok(Some("stopped waiting for the page: the user pressed Stop".into()));
                    }
                };
                let asked = match &mut quiet {
                    Some(q) => q.wait().await,
                    None => false,
                };
                if !asked {
                    return r;
                }
            }
        };
        // A navigation the page kept from leaving would wait for a load that never comes.
        let work = async {
            tokio::select! {
                r = work => r,
                () = &mut stayed, if navigating => Err(Error::Refused(dialogs::STAYED.into())),
            }
        };
        let work = async {
            match &mut holding {
                Some((h, paused, hold)) => h.run(*hold, paused, work).await,
                None => work.await,
            }
        };
        let (r, mutations) = effects::collect_while(&mut requests, &sessions, work).await;
        let held = match holding {
            Some((h, mut paused, _)) => Some(h.finish(&mut paused).await),
            None => None,
        };
        let _ = cdp.send(top, "Network.disable", json!({})).await;
        // Released whatever failed, settle included.
        self.release(&frames).await;
        match held {
            Some(Err(e)) => return Err(e),
            Some(Ok(Held::Denied(asked))) => {
                return Err(Error::Denied(format!(
                    "{}: user denied {asked}: the action ran, nothing was sent",
                    bagent_core::Code::DeniedByUser
                )));
            }
            _ => {}
        }
        let answered = self.dialogs.take_notes();
        // Chrome reports the navigation the page kept from leaving as aborted.
        let r = if navigating && answered.iter().any(|n| n == dialogs::STAYED) {
            Err(Error::Refused(dialogs::STAYED.into()))
        } else {
            r
        };
        let note = r?;
        let note = match (note, answered.is_empty()) {
            (note, true) => note,
            (Some(n), false) => Some(format!("{n}; {}", answered.join("; "))),
            (None, false) => Some(answered.join("; ")),
        };
        let (_, after) = act::top_frame(cdp, self.top.as_deref()).await?;
        let navigated = after != before;
        Ok(Some(ActOutcome {
            effects: Effects {
                mutations,
                navigated,
            },
            url: self.url_now().await?,
            navigated,
            note,
        }))
    }

    async fn release(&self, frames: &Frames) {
        let mut sessions = vec![frames.top.as_deref()];
        sessions.extend(frames.oopifs.keys().map(|s| Some(s.as_str())));
        act::release(self.cdp.as_ref(), &sessions).await;
    }
}

#[async_trait]
impl Browser for CdpBrowser {
    async fn snapshot(&self, opts: &SnapshotOpts) -> Result<Snapshot> {
        let mut st = self.state.lock().await;
        let frames = self.frames(&mut st);
        if opts.form {
            return act::form_snapshot(self.cdp.as_ref(), &frames, &mut st.page, opts).await;
        }
        st.page.snapshot(opts).await
    }

    async fn act(&self, action: &Action) -> Result<ActOutcome> {
        self.act_with(action, None)
            .await?
            .ok_or_else(|| Error::Other("the action did not run".into()))
    }

    /// Holds clicks, key presses and typing (a newline is Enter). A page under a service
    /// worker may send through it, out of this page's interception.
    async fn act_holding(&self, action: &Action, hold: &dyn Hold) -> Result<Option<ActOutcome>> {
        if !matches!(
            action,
            Action::Click { .. } | Action::Press { .. } | Action::Type { .. }
        ) {
            return Ok(None);
        }
        let sw = self
            .cdp
            .send(
                self.top.as_deref(),
                "Runtime.evaluate",
                json!({"expression": "!!navigator.serviceWorker?.controller", "returnByValue": true}),
            )
            .await?;
        if sw["result"]["value"].as_bool() != Some(false) {
            return Ok(None);
        }
        self.act_with(action, Some(hold)).await
    }

    /// Resolves the target the way `act` will, then reads the live node.
    async fn describe(&self, target: Option<&Target>) -> Result<Option<Element>> {
        let mut st = self.state.lock().await;
        let frames = self.frames(&mut st);
        let cdp = self.cdp.as_ref();
        let node = match target {
            Some(t) => self.resolve(&mut st, &frames, t).await.map(Some),
            None => act::focused(cdp, self.top.as_deref()).await,
        };
        let r = match node {
            Ok(Some(n)) => act::describe_node(cdp, self.top.as_deref(), &n)
                .await
                .map(Some),
            Ok(None) => Ok(None),
            Err(e) => Err(e),
        };
        self.release(&frames).await;
        r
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
        let _b = CdpBrowser::attach(f.clone(), Some("T")).await.unwrap();
        let a = f.calls(AUTO_ATTACH);
        assert_eq!(a[0].0.as_deref(), Some("T"));
        assert_eq!(a[0].1["flatten"], true);
    }

    #[tokio::test]
    async fn oopif_attach_and_detach_are_tracked() {
        let f = fake_page();
        let b = CdpBrowser::attach(f.clone(), Some("T")).await.unwrap();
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
                parent: Some("T".into()),
                frame_id: "F1".into()
            }
        );
        assert_eq!(fr.oopifs["S2"].parent.as_deref(), Some("S1"));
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
        let b = CdpBrowser::attach(f.clone(), Some("T")).await.unwrap();
        let out = b.act(&Action::Press { key: "Tab".into() }).await.unwrap();
        assert_eq!(
            out,
            ActOutcome {
                effects: Default::default(),
                url: "https://a.test/x".into(),
                navigated: false,
                note: None,
            }
        );
        assert_eq!(f.calls("Input.dispatchKeyEvent").len(), 2);
    }

    #[tokio::test]
    async fn act_reports_the_data_changing_requests_it_sent() {
        let f = fake_page();
        let b = CdpBrowser::attach(f.clone(), Some("T")).await.unwrap();
        // Off until an action runs: a busy page would stream its traffic the whole time.
        assert_eq!(f.calls("Network.enable").len(), 0);
        let tx = f.events.clone();
        tokio::spawn(async move {
            sleep(Duration::from_millis(20)).await;
            for (session, method) in [("T", "POST"), ("OTHER", "DELETE"), ("T", "GET")] {
                let _ = tx.send(Event {
                    session_id: Some(session.into()),
                    method: "Network.requestWillBeSent".into(),
                    params: json!({
                        "request": {"method": method, "url": "https://a.test/save"},
                        "type": "Fetch",
                        "documentURL": "https://a.test/x",
                    }),
                });
            }
        });
        let out = b.act(&Action::Press { key: "Tab".into() }).await.unwrap();
        assert_eq!(out.effects.mutations, vec!["POST /save"]);
        assert!(!out.effects.navigated);
        assert_eq!(f.calls("Network.enable").len(), 1);
        assert_eq!(f.calls("Network.disable").len(), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn act_continues_and_releases_objects_when_settle_is_capped() {
        // L18: a navigation that never finishes must not leak the action's object group; past
        // the settle cap the action continues with a note instead of failing.
        let f = fake_page();
        let b = Arc::new(CdpBrowser::attach(f.clone(), Some("T")).await.unwrap());
        let act = tokio::spawn({
            let b = b.clone();
            async move {
                b.act(&Action::Press {
                    key: "Enter".into(),
                })
                .await
            }
        });
        while f.calls("Input.dispatchKeyEvent").len() < 2 {
            sleep(Duration::from_millis(1)).await;
        }
        f.events
            .send(Event {
                session_id: Some("T".into()),
                method: "Page.frameStartedLoading".into(),
                params: json!({"frameId": "TOP"}),
            })
            .unwrap();
        let out = act.await.unwrap().unwrap();
        assert!(out.note.unwrap().contains("still loading"));
        assert!(!f.calls("Runtime.releaseObjectGroup").is_empty());
    }

    #[tokio::test]
    async fn unknown_ref_fails_before_any_input() {
        let f = fake_page();
        let b = CdpBrowser::attach(f.clone(), Some("T")).await.unwrap();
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
        let b = CdpBrowser::attach(f, Some("T")).await.unwrap();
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

    /// The extension relay: the tab root takes commands without a session id and rejects any
    /// other; one button (backend id 5) at quad (10..30, 10..20).
    fn relay_page() -> Arc<Fake> {
        Arc::new(Fake::new(relay))
    }

    fn relay(s: Option<&str>, m: &str, p: &serde_json::Value) -> Result<serde_json::Value> {
        {
            if s.is_some() {
                return Err(Error::Transport(format!("no such session for {m}")));
            }
            match m {
                "Page.getFrameTree" => Ok(
                    json!({"frameTree": {"frame": {"id": "TOP", "url": "https://a.test/", "loaderId": "L"}}}),
                ),
                "Runtime.evaluate" if p["expression"] == "location.href" => {
                    Ok(json!({"result": {"value": "https://a.test/"}}))
                }
                "Runtime.evaluate" if p["returnByValue"] == true => {
                    Ok(json!({"result": {"value": {"url": "https://a.test/", "title": "A"}}}))
                }
                "Accessibility.getFullAXTree" => Ok(json!({"nodes": [
                    {"nodeId": "1", "role": {"value": "RootWebArea"}, "name": {"value": "A"},
                     "backendDOMNodeId": 1, "childIds": ["2"]},
                    {"nodeId": "2", "role": {"value": "button"}, "name": {"value": "Go"},
                     "backendDOMNodeId": 5, "childIds": []}
                ]})),
                "DOM.resolveNode" => Ok(json!({"object": {"objectId": "btn"}})),
                "Runtime.callFunctionOn" => Ok(json!({"result": {"value": true}})),
                "DOM.getContentQuads" => Ok(json!({"quads": [[10, 10, 30, 10, 30, 20, 10, 20]]})),
                "DOM.getNodeForLocation" => Ok(json!({"backendNodeId": 5})),
                _ => Ok(json!({})),
            }
        }
    }

    /// `relay_page`, with a service worker controlling the page or not.
    fn relay_page_sw(sw: bool) -> Arc<Fake> {
        Arc::new(Fake::new(move |s, m, p| {
            if m == "Runtime.evaluate" && p["expression"] == "!!navigator.serviceWorker?.controller"
            {
                return Ok(json!({"result": {"value": sw}}));
            }
            relay(s, m, p)
        }))
    }

    struct Deny;

    #[async_trait]
    impl Hold for Deny {
        async fn approve(&self, _: &bagent_core::Sending) -> Result<bagent_core::Decision> {
            Ok(bagent_core::Decision::Deny)
        }
    }

    #[tokio::test]
    async fn nothing_is_held_on_a_page_with_a_service_worker() {
        let f = relay_page_sw(true);
        let b = CdpBrowser::attach(f.clone(), None).await.unwrap();
        b.snapshot(&SnapshotOpts::default()).await.unwrap();
        let press = Action::Press {
            key: "Enter".into(),
        };
        assert!(b.act_holding(&press, &Deny).await.unwrap().is_none());
        let click = Action::Click {
            target: Ref(1).into(),
        };
        assert!(b.act_holding(&click, &Deny).await.unwrap().is_none());
        assert!(f.calls("Input.dispatchKeyEvent").is_empty());
        assert!(f.calls("Input.dispatchMouseEvent").is_empty());
        assert!(f.calls("Fetch.enable").is_empty());
    }

    #[tokio::test]
    async fn a_denied_click_runs_and_sends_nothing() {
        let f = relay_page_sw(false);
        let b = CdpBrowser::attach(f.clone(), None).await.unwrap();
        b.snapshot(&SnapshotOpts::default()).await.unwrap();
        let tx = f.events.clone();
        let fk = f.clone();
        tokio::spawn(async move {
            while fk.calls("Input.dispatchMouseEvent").len() < 3 {
                sleep(Duration::from_millis(2)).await;
            }
            let _ = tx.send(Event {
                session_id: None,
                method: "Fetch.requestPaused".into(),
                params: json!({"requestId": "p1", "resourceType": "Fetch",
                               "request": {"method": "POST", "url": "https://a.test/publish"}}),
            });
        });
        let click = Action::Click {
            target: Ref(1).into(),
        };
        let e = b.act_holding(&click, &Deny).await.unwrap_err();
        assert!(
            matches!(&e, Error::Denied(m) if m.contains("POST https://a.test/publish") && m.contains("nothing was sent")),
            "{e:?}"
        );
        assert_eq!(f.calls("Input.dispatchMouseEvent").len(), 3);
        assert_eq!(f.calls("Fetch.failRequest").len(), 1);
        assert!(f.calls("Fetch.continueRequest").is_empty());
        assert_eq!(f.calls("Fetch.disable").len(), 1);
        assert_eq!(f.calls("Network.disable").len(), 1);
    }

    #[tokio::test]
    async fn snapshot_and_click_work_on_a_sessionless_root() {
        let f = relay_page();
        let b = CdpBrowser::attach(f.clone(), None).await.unwrap();
        let snap = b.snapshot(&SnapshotOpts::default()).await.unwrap();
        assert!(
            snap.text.contains(r#"button "Go" [ref=e1]"#),
            "{}",
            snap.text
        );
        b.act(&Action::Click {
            target: Ref(1).into(),
        })
        .await
        .unwrap();
        assert_eq!(f.calls("Input.dispatchMouseEvent").len(), 3);
        assert!(f.log.lock().unwrap().iter().all(|(s, _, _)| s.is_none()));
    }

    #[tokio::test]
    async fn oopifs_attached_under_a_sessionless_root_are_tracked() {
        let f = relay_page();
        let b = CdpBrowser::attach(f.clone(), None).await.unwrap();
        f.events
            .send(Event {
                session_id: None,
                method: "Target.attachedToTarget".into(),
                params: json!({"sessionId": "S1", "targetInfo": {"targetId": "F1", "type": "iframe"}}),
            })
            .unwrap();
        for _ in 0..100 {
            if !lock(&b.oopifs).oopifs.is_empty() {
                break;
            }
            sleep(Duration::from_millis(5)).await;
        }
        assert_eq!(lock(&b.oopifs).oopifs["S1"].parent, None);
    }

    #[tokio::test]
    async fn lagged_watcher_resyncs_oopifs_from_targets() {
        let f = Arc::new(Fake::new(|s, m, p| match (s, m) {
            (_, "Target.getTargets") => Ok(json!({"targetInfos": [
                {"targetId": "TOP", "type": "page"},
                {"targetId": "F1", "type": "iframe"},
                {"targetId": "OTHER_TAB_FRAME", "type": "iframe"}
            ]})),
            (Some("T"), "DOM.getFrameOwner") if p["frameId"] == "F1" => {
                Ok(json!({"backendNodeId": 9}))
            }
            (_, "DOM.getFrameOwner") => Err(Error::NotFound("frame not found".into())),
            (Some("T"), "Target.attachToTarget") => Ok(json!({"sessionId": "S1"})),
            _ => Ok(json!({})),
        }));
        let b = CdpBrowser::attach(f.clone(), Some("T")).await.unwrap();
        // A stale session whose target is gone, and an attach event lost in a burst.
        lock(&b.oopifs).oopifs.insert(
            "OLD".into(),
            Oopif {
                parent: Some("T".into()),
                frame_id: "F0".into(),
            },
        );
        f.events
            .send(Event {
                session_id: Some("T".into()),
                method: "Target.attachedToTarget".into(),
                params: json!({"sessionId": "S1", "targetInfo": {"targetId": "F1", "type": "iframe"}}),
            })
            .unwrap();
        for _ in 0..100 {
            f.events
                .send(Event {
                    session_id: Some("T".into()),
                    method: "Network.dataReceived".into(),
                    params: json!({}),
                })
                .unwrap();
        }
        for _ in 0..200 {
            if lock(&b.oopifs).oopifs.contains_key("S1") {
                break;
            }
            sleep(Duration::from_millis(5)).await;
        }
        let fr = lock(&b.oopifs).clone();
        assert_eq!(
            fr.oopifs.get("S1"),
            Some(&Oopif {
                parent: Some("T".into()),
                frame_id: "F1".into()
            })
        );
        assert_eq!(fr.oopifs.len(), 1, "{fr:?}");
    }

    #[tokio::test]
    async fn a_poisoned_frame_lock_does_not_panic() {
        let f = fake_page();
        let b = Arc::new(CdpBrowser::attach(f, Some("T")).await.unwrap());
        let b2 = b.clone();
        let _ = std::thread::spawn(move || {
            let _g = b2.oopifs.lock().unwrap();
            panic!("poison");
        })
        .join();
        assert!(b.oopifs.is_poisoned());
        b.act(&Action::Press { key: "Tab".into() }).await.unwrap();
    }
}
