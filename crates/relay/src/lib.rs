//! Daemon side of the extension relay. Chrome starts `bagent` as a native messaging host, which
//! opens an `extension_link` on the daemon socket and pipes `RelayMsg` JSON lines both ways;
//! `ExtRelay::serve` runs one such link. The extension forwards CDP over `chrome.debugger` for
//! several tabs at once; `ExtRelay::tab` is the `CdpTransport` of one of them.
//!
//! There is no handshake secret: Chrome checks the extension id against the host manifest's
//! `allowed_origins`, and only the same user can open the 0600 daemon socket. A link counts as
//! connected once the extension said `hello`; a newer link replaces an older one.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime};

use async_trait::async_trait;
use bagent_cdp::{CdpTransport, Event};
use bagent_core::relay::{RelayMsg, Remember, TabInfo};
use bagent_core::{Error, Result};
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::{broadcast, mpsc, oneshot};

const EVENT_CAPACITY: usize = 1024;

pub struct RelayConfig {
    /// A CDP command (`Runtime.evaluate` included).
    pub command_timeout: Duration,
    /// An extension request: `list_tabs`, `attach`, `open_tab`, `close_tab`.
    pub request_timeout: Duration,
    pub ping_interval: Duration,
    /// Silence after which a linked extension counts as dead and its link is dropped.
    pub dead_after: Duration,
}

impl Default for RelayConfig {
    fn default() -> Self {
        Self {
            command_timeout: Duration::from_secs(15),
            request_timeout: Duration::from_secs(10),
            ping_interval: Duration::from_secs(5),
            dead_after: Duration::from_secs(15),
        }
    }
}

const STOPPED: &str = "the Druzhe extension stopped responding; it reconnects by itself, \
                       or reload it in chrome://extensions";
const DISCONNECTED: &str = "extension disconnected";

/// Non-CDP replies the extension sends, plus our own disconnect marker (with the reason) so
/// waiters stop early.
#[derive(Clone)]
enum Notice {
    Msg(RelayMsg),
    Disconnected(&'static str),
}

#[derive(Default)]
struct ConnState {
    /// Generation and outbound queue of the active link (one that said hello).
    active: Option<(u64, mpsc::UnboundedSender<RelayMsg>)>,
    next_gen: u64,
    replies: HashMap<u64, oneshot::Sender<Result<Value>>>,
}

/// Which tabs the extension has attached, and who they belong to.
#[derive(Default)]
struct Tabs {
    /// Attached tabs, the one attached last at the end.
    attached: Vec<i64>,
    /// Opened by `open_tab` (the Druzhe group).
    agent: HashSet<i64>,
    /// Attached by the user from the popup (an `attached` nobody asked for).
    user: HashSet<i64>,
    /// Our `attach` requests not yet answered.
    requested: HashSet<i64>,
    /// Per-tab event channels of the `ExtTab` views.
    events: HashMap<i64, broadcast::Sender<Event>>,
}

impl Tabs {
    fn attached(&mut self, tab: i64) {
        self.attached.retain(|t| *t != tab);
        self.attached.push(tab);
        if !self.requested.remove(&tab) && !self.agent.contains(&tab) {
            self.user.insert(tab);
        }
    }

    fn detached(&mut self, tab: Option<i64>) {
        match tab {
            Some(t) => {
                self.attached.retain(|a| *a != t);
                self.agent.remove(&t);
                self.user.remove(&t);
                self.requested.remove(&t);
                self.events.remove(&t);
            }
            None => *self = Tabs::default(),
        }
    }
}

/// What the daemon tells the extension after its hello.
#[derive(Clone)]
struct Welcome {
    mode: String,
    dashboard_url: Option<String>,
}

struct Inner {
    config: RelayConfig,
    conn: Mutex<ConnState>,
    events: broadcast::Sender<Event>,
    notices: broadcast::Sender<Notice>,
    /// The last extension that said hello, kept after it disconnects.
    ext: Mutex<Option<ExtensionInfo>>,
    welcome: Mutex<Welcome>,
    tabs: Mutex<Tabs>,
    /// The user lets the agent attach any tab (the daemon's `settings`).
    any_tab: AtomicBool,
    /// The last `Settings` and `Update`, sent again to each new link.
    settings: Mutex<Option<RelayMsg>>,
    update: Mutex<Option<RelayMsg>>,
    /// The extension's "Allow access to file URLs", once it said (`hello`, `file_access`).
    file_access: Mutex<Option<bool>>,
    next_id: AtomicU64,
    /// Open `ConfirmAsk`s by id, sent again to each new link.
    asks: Mutex<BTreeMap<u64, RelayMsg>>,
    /// Open `Attention`s by id, sent again to each new link like `asks`.
    attention: Mutex<BTreeMap<u64, RelayMsg>>,
    /// The popup's answers: (ask id, approve, remember).
    answers: broadcast::Sender<(u64, bool, Option<Remember>)>,
    /// The user's controls from the side panel: `Takeover` and `Stop`.
    controls: broadcast::Sender<RelayMsg>,
    /// Answers the extension's `StatusAsk`; unanswered while unset.
    status: Mutex<Option<StatusFn>>,
}

type StatusFn = Arc<dyn Fn() -> RelayMsg + Send + Sync>;

/// What the last extension reported, for status displays.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtensionInfo {
    /// `ext_version` from its hello.
    pub version: String,
    /// When it last sent anything (pongs included).
    pub last_seen: SystemTime,
    /// Loaded unpacked, so Chrome won't update it.
    pub unpacked: bool,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

pub struct ExtRelay {
    inner: Arc<Inner>,
}

impl ExtRelay {
    pub fn new(config: RelayConfig) -> Self {
        Self {
            inner: Arc::new(Inner {
                config,
                conn: Mutex::default(),
                events: broadcast::channel(EVENT_CAPACITY).0,
                notices: broadcast::channel(EVENT_CAPACITY).0,
                ext: Mutex::default(),
                welcome: Mutex::new(Welcome {
                    mode: "daemon".into(),
                    dashboard_url: None,
                }),
                tabs: Mutex::default(),
                any_tab: AtomicBool::new(false),
                settings: Mutex::default(),
                update: Mutex::default(),
                file_access: Mutex::default(),
                next_id: AtomicU64::new(1),
                asks: Mutex::default(),
                attention: Mutex::default(),
                answers: broadcast::channel(EVENT_CAPACITY).0,
                controls: broadcast::channel(EVENT_CAPACITY).0,
                status: Mutex::default(),
            }),
        }
    }

    /// What `welcome` says: the serving process (`daemon`, `ui`, `mcp`) and, for the dashboard,
    /// its URL.
    pub fn set_welcome(&self, mode: &str, dashboard_url: Option<String>) {
        *lock(&self.inner.welcome) = Welcome {
            mode: mode.to_string(),
            dashboard_url,
        };
    }

    /// True while a link is up and its extension has said hello.
    /// What answers the extension's `StatusAsk`: a `RelayMsg::Status`.
    pub fn on_status_ask(&self, f: impl Fn() -> RelayMsg + Send + Sync + 'static) {
        *lock(&self.inner.status) = Some(Arc::new(f));
    }

    pub fn is_connected(&self) -> bool {
        lock(&self.inner.conn).active.is_some()
    }

    /// Waits up to `limit` for a link (the native host retries every 2 s after the socket
    /// changes hands); true once linked.
    pub async fn wait_connected(&self, limit: Duration) -> bool {
        let deadline = tokio::time::Instant::now() + limit;
        while !self.is_connected() {
            if tokio::time::Instant::now() >= deadline {
                return false;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        true
    }

    /// The last extension's version and when it was last heard from.
    pub fn extension_info(&self) -> Option<ExtensionInfo> {
        lock(&self.inner.ext).clone()
    }

    /// The tab the user attached last from the popup, while it stays attached.
    pub fn adopted(&self) -> Option<i64> {
        let t = lock(&self.inner.tabs);
        t.attached
            .iter()
            .rev()
            .find(|id| t.user.contains(id))
            .copied()
    }

    /// Tabs the user attached from the popup, while they stay attached.
    pub fn user_tabs(&self) -> HashSet<i64> {
        lock(&self.inner.tabs).user.clone()
    }

    /// Tabs `open_tab` opened, while they stay attached.
    pub fn agent_tabs(&self) -> HashSet<i64> {
        lock(&self.inner.tabs).agent.clone()
    }

    /// Every attached tab, the one attached last at the end.
    pub fn attached_tabs(&self) -> Vec<i64> {
        lock(&self.inner.tabs).attached.clone()
    }

    /// Whether the user lets the agent use any tab, as last set by `set_settings`.
    pub fn any_tab(&self) -> bool {
        self.inner.any_tab.load(Ordering::SeqCst)
    }

    /// Whether the extension may read file URLs, which uploads need; none until it says.
    pub fn file_access(&self) -> Option<bool> {
        *lock(&self.inner.file_access)
    }

    /// Shows a `ConfirmAsk` in the popup, now if the extension is linked and again on every
    /// new link until `confirm_cancel`. Other messages are ignored.
    pub fn confirm_ask(&self, ask: RelayMsg) {
        let RelayMsg::ConfirmAsk { id, .. } = &ask else {
            return;
        };
        lock(&self.inner.asks).insert(*id, ask.clone());
        // Not linked: the next link gets it.
        let _ = self.inner.post(ask);
    }

    /// Withdraws ask `id` from the popup (answered elsewhere, timed out or withdrawn).
    pub fn confirm_cancel(&self, id: u64) {
        if lock(&self.inner.asks).remove(&id).is_some() {
            let _ = self.inner.post(RelayMsg::ConfirmCancel { id });
        }
    }

    /// Tells the popup the user has to act (an `Attention`), now if linked and again on every
    /// new link until `attention_clear`. Other messages are ignored.
    pub fn attention(&self, msg: RelayMsg) {
        let RelayMsg::Attention { id, .. } = &msg else {
            return;
        };
        lock(&self.inner.attention).insert(*id, msg.clone());
        // Not linked: the next link gets it.
        let _ = self.inner.post(msg);
    }

    /// Ends attention `id` (solved, timed out or withdrawn).
    pub fn attention_clear(&self, id: u64) {
        if lock(&self.inner.attention).remove(&id).is_some() {
            let _ = self.inner.post(RelayMsg::AttentionClear { id });
        }
    }

    /// The popup's answers to open asks, as (id, approve, the user's "remember" choice).
    pub fn confirm_answers(&self) -> broadcast::Receiver<(u64, bool, Option<Remember>)> {
        self.inner.answers.subscribe()
    }

    /// The user's `Takeover`, `Stop`, `AttentionFix` and `AttentionDecline` (for an open
    /// attention), "Any tab" (`Policy`), the gear's `DashboardOpen` and `UpdateRun`, from the
    /// extension.
    pub fn controls(&self) -> broadcast::Receiver<RelayMsg> {
        self.inner.controls.subscribe()
    }

    /// Shows a `RunStep` or `RunRecap` in the side panel; dropped when no extension is linked
    /// (the dashboard still has it). Other messages are ignored.
    pub fn notify(&self, msg: RelayMsg) {
        if matches!(msg, RelayMsg::RunStep { .. } | RelayMsg::RunRecap { .. }) {
            let _ = self.inner.post(msg);
        }
    }

    /// Tells the extension the settings it shows and enforces, now if linked and again on
    /// every new link.
    pub fn set_settings(&self, approvals_mode: &str, any_tab: bool) {
        self.inner.any_tab.store(any_tab, Ordering::SeqCst);
        let msg = RelayMsg::Settings {
            approvals_mode: approvals_mode.to_string(),
            any_tab,
        };
        *lock(&self.inner.settings) = Some(msg.clone());
        let _ = self.inner.post(msg);
    }

    /// Tells the extension about versions and an update in progress (an `Update`), now if
    /// linked and again on every new link. Other messages are ignored.
    pub fn set_update(&self, msg: RelayMsg) {
        if matches!(msg, RelayMsg::Update { .. }) {
            *lock(&self.inner.update) = Some(msg.clone());
            let _ = self.inner.post(msg);
        }
    }

    /// Answers the extension's `DashboardOpen` with the dashboard URL or why there is none;
    /// dropped when no extension is linked.
    pub fn dashboard(&self, url: std::result::Result<String, String>) {
        let (url, error) = match url {
            Ok(u) => (Some(u), None),
            Err(e) => (None, Some(e)),
        };
        let _ = self.inner.post(RelayMsg::Dashboard { url, error });
    }

    /// The CDP transport of one attached tab: commands carry its id and only its events
    /// come through.
    pub fn tab(&self, tab_id: i64) -> ExtTab {
        let events = lock(&self.inner.tabs)
            .events
            .entry(tab_id)
            .or_insert_with(|| broadcast::channel(EVENT_CAPACITY).0)
            .clone();
        ExtTab {
            inner: self.inner.clone(),
            tab_id,
            events,
        }
    }

    /// Runs one link: `RelayMsg` JSON lines in both directions until either side closes or a
    /// newer link replaces it. The link becomes the active one on the extension's hello, which
    /// is answered with `welcome`.
    pub async fn serve<R, W>(&self, reader: R, mut writer: W) -> Result<()>
    where
        R: AsyncRead + Unpin,
        W: AsyncWrite + Unpin,
    {
        let inner = &self.inner;
        let mut lines = BufReader::new(reader).lines();
        let (out, mut out_rx) = mpsc::unbounded_channel();
        // Held here until hello; then the active state owns it, and a newer link dropping it
        // ends this one.
        let mut out = Some(out);
        let mut generation = None;
        let every = inner.config.ping_interval;
        let mut ping = tokio::time::interval_at(tokio::time::Instant::now() + every, every);
        let mut heard = tokio::time::Instant::now();
        let mut reason = DISCONNECTED;
        // Writes go through their own queue and future: a write blocked on a full pipe must
        // never stop the reading below, or both ends wait on each other forever.
        let (wtx, mut wrx) = mpsc::unbounded_channel::<RelayMsg>();
        let write = async {
            while let Some(m) = wrx.recv().await {
                send_line(&mut writer, &m).await?;
            }
            Ok::<(), Error>(())
        };
        let send = |m: RelayMsg| {
            let _ = wtx.send(m);
        };
        let read = async {
            loop {
                tokio::select! {
                    msg = out_rx.recv() => match msg {
                        Some(m) => send(m),
                        None => break Ok(()),
                    },
                    _ = ping.tick(), if generation.is_some() => send(RelayMsg::Ping),
                    // Ended here, the native host sees the stream close and links again.
                    _ = tokio::time::sleep_until(heard + inner.config.dead_after), if generation.is_some() => {
                        tracing::warn!("relay: no message from the extension in {:?}; dropping the link",
                            inner.config.dead_after);
                        reason = STOPPED;
                        break Err(Error::Transport(STOPPED.into()));
                    }
                    line = lines.next_line() => {
                        heard = tokio::time::Instant::now();
                        match line {
                        Ok(Some(l)) if l.trim().is_empty() => {}
                        Ok(Some(l)) => match serde_json::from_str::<RelayMsg>(&l) {
                            Ok(RelayMsg::Hello { ext_version, file_access, unpacked }) => {
                                if file_access.is_some() {
                                    *lock(&inner.file_access) = file_access;
                                }
                                *lock(&inner.ext) = Some(ExtensionInfo {
                                    version: ext_version,
                                    last_seen: SystemTime::now(),
                                    unpacked: unpacked == Some(true),
                                });
                                if let Some(o) = out.take() {
                                    generation = Some(inner.activate(o));
                                }
                                send(inner.welcome_msg());
                                if let Some(m) = lock(&inner.settings).clone() {
                                    send(m);
                                }
                                if let Some(m) = lock(&inner.update).clone() {
                                    send(m);
                                }
                                // Questions asked while no popup was linked.
                                let asks: Vec<RelayMsg> =
                                    lock(&inner.asks).values().cloned().collect();
                                asks.into_iter().for_each(send);
                                let open: Vec<RelayMsg> =
                                    lock(&inner.attention).values().cloned().collect();
                                open.into_iter().for_each(send);
                            }
                            Ok(m) => match generation {
                                Some(g) => inner.dispatch(g, m),
                                None => tracing::debug!("relay: message before hello: {m:?}"),
                            },
                            Err(e) => tracing::warn!("relay: unparsable message: {e}"),
                        },
                        Ok(None) => break Ok(()),
                        Err(e) => break Err(e.into()),
                        }
                    }
                }
            }
        };
        let res = tokio::select! {
            r = read => r,
            r = write => r,
        };
        if let Some(g) = generation {
            inner.deactivate(Some(g), reason);
        }
        res
    }

    /// Attaches `chrome.debugger` to a tab; resolves when the extension reports `Attached`.
    /// The extension refuses tabs it does not allow (see `any_tab`).
    pub async fn attach(&self, tab_id: i64) -> Result<()> {
        lock(&self.inner.tabs).requested.insert(tab_id);
        let res = self
            .request(RelayMsg::Attach { tab_id }, |m| match m {
                RelayMsg::Attached { tab_id: t } if *t == tab_id => Some(Ok(())),
                RelayMsg::Detached { tab_id: t, reason } if t.is_none_or(|t| t == tab_id) => Some(
                    Err(Error::Transport(format!("tab {tab_id} detached: {reason}"))),
                ),
                _ => None,
            })
            .await;
        if res.is_err() {
            lock(&self.inner.tabs).requested.remove(&tab_id);
        }
        res
    }

    /// Opens `url` in a new agent-owned tab, which the extension attaches; returns its id.
    pub async fn open_tab(&self, url: &str, active: bool) -> Result<i64> {
        let msg = RelayMsg::OpenTab {
            url: url.to_string(),
            active,
        };
        self.request(msg, |m| match m {
            RelayMsg::Opened { tab_id } => Some(Ok(*tab_id)),
            _ => None,
        })
        .await
    }

    /// Closes an agent-owned tab; the extension refuses any other.
    pub async fn close_tab(&self, tab_id: i64) -> Result<()> {
        self.request(RelayMsg::CloseTab { tab_id }, |m| match m {
            RelayMsg::Detached {
                tab_id: Some(t), ..
            } if *t == tab_id => Some(Ok(())),
            _ => None,
        })
        .await
    }

    /// Reloads the extension (an unpacked one then runs a rebuilt `dist`). No reply: the link
    /// drops and the native host links again once the extension has restarted.
    pub fn reload(&self) -> Result<()> {
        self.inner.post(RelayMsg::Reload)
    }

    /// Brings a tab to the front. The extension sends no reply.
    pub fn activate_tab(&self, tab_id: i64) -> Result<()> {
        self.inner.post(RelayMsg::ActivateTab { tab_id })
    }

    /// Detaches the debugger from one tab, leaving it open, and forgets it.
    pub fn detach(&self, tab_id: i64) -> Result<()> {
        self.detach_tab(tab_id, false)
    }

    /// The user's release from the dashboard: detaches like `detach`, and the extension also
    /// drops the tab's grant (closing it if the agent opened it).
    pub fn release(&self, tab_id: i64) -> Result<()> {
        self.detach_tab(tab_id, true)
    }

    fn detach_tab(&self, tab_id: i64, release: bool) -> Result<()> {
        self.inner.post(RelayMsg::Detach {
            tab_id: Some(tab_id),
            release,
        })?;
        lock(&self.inner.tabs).detached(Some(tab_id));
        Ok(())
    }

    pub async fn list_tabs(&self) -> Result<Vec<TabInfo>> {
        self.request(RelayMsg::ListTabs, |m| match m {
            RelayMsg::Tabs { tabs } => Some(Ok(tabs.clone())),
            _ => None,
        })
        .await
    }

    /// Sends `msg` and waits for the first notice `pick` accepts. An `error` reply fails it.
    async fn request<T>(
        &self,
        msg: RelayMsg,
        mut pick: impl FnMut(&RelayMsg) -> Option<Result<T>>,
    ) -> Result<T> {
        // Subscribe before sending so a fast reply cannot be missed.
        let mut rx = self.inner.notices.subscribe();
        self.inner.post(msg)?;
        let wait = async {
            loop {
                match rx.recv().await {
                    Ok(Notice::Msg(RelayMsg::Error { message })) => {
                        return Err(Error::Extension(message));
                    }
                    Ok(Notice::Msg(m)) => {
                        if let Some(res) = pick(&m) {
                            return res;
                        }
                    }
                    Ok(Notice::Disconnected(why)) => return Err(Error::Transport(why.into())),
                    Err(broadcast::error::RecvError::Closed) => {
                        return Err(Error::Transport(DISCONNECTED.into()));
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => {}
                }
            }
        };
        tokio::time::timeout(self.inner.config.request_timeout, wait)
            .await
            .map_err(|_| Error::Timeout("waiting for extension".into()))?
    }
}

/// Commands without a tab id go to the tab attached last, as before multi-tab.
#[async_trait]
impl CdpTransport for ExtRelay {
    async fn send(&self, session_id: Option<&str>, method: &str, params: Value) -> Result<Value> {
        self.inner.cdp(None, session_id, method, params).await
    }

    fn events(&self) -> broadcast::Receiver<Event> {
        self.inner.events.subscribe()
    }
}

/// One tab of the extension as a `CdpTransport` (`ExtRelay::tab`).
pub struct ExtTab {
    inner: Arc<Inner>,
    tab_id: i64,
    events: broadcast::Sender<Event>,
}

impl ExtTab {
    pub fn tab_id(&self) -> i64 {
        self.tab_id
    }
}

#[async_trait]
impl CdpTransport for ExtTab {
    async fn send(&self, session_id: Option<&str>, method: &str, params: Value) -> Result<Value> {
        self.inner
            .cdp(Some(self.tab_id), session_id, method, params)
            .await
    }

    fn events(&self) -> broadcast::Receiver<Event> {
        self.events.subscribe()
    }
}

impl Inner {
    async fn cdp(
        &self,
        tab_id: Option<i64>,
        session_id: Option<&str>,
        method: &str,
        params: Value,
    ) -> Result<Value> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        {
            let mut c = lock(&self.conn);
            let Some((_, out)) = &c.active else {
                return Err(Error::Transport("extension not connected".into()));
            };
            let msg = RelayMsg::Cdp {
                tab_id,
                session_id: session_id.map(String::from),
                id,
                method: method.to_string(),
                params,
            };
            if out.send(msg).is_err() {
                return Err(Error::Transport("extension not connected".into()));
            }
            c.replies.insert(id, tx);
        }
        let timeout = self.config.command_timeout;
        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(res)) => res,
            Ok(Err(_)) => Err(Error::Transport(format!(
                "extension disconnected during {method}"
            ))),
            Err(_) => {
                lock(&self.conn).replies.remove(&id);
                Err(Error::Timeout(format!("{method} after {timeout:?}")))
            }
        }
    }

    fn welcome_msg(&self) -> RelayMsg {
        let w = lock(&self.welcome).clone();
        RelayMsg::Welcome {
            mode: w.mode,
            dashboard_url: w.dashboard_url,
        }
    }

    fn post(&self, msg: RelayMsg) -> Result<()> {
        let c = lock(&self.conn);
        match &c.active {
            Some((_, out)) if out.send(msg).is_ok() => Ok(()),
            _ => Err(Error::Transport("extension not connected".into())),
        }
    }

    /// Makes a link the active one. Dropping the previous sender ends the old link, and
    /// clearing replies fails its in-flight commands.
    fn activate(&self, out: mpsc::UnboundedSender<RelayMsg>) -> u64 {
        let mut c = lock(&self.conn);
        let had = c.active.is_some();
        c.next_gen += 1;
        let generation = c.next_gen;
        c.active = Some((generation, out));
        c.replies.clear();
        drop(c);
        if had {
            let _ = self.notices.send(Notice::Disconnected(DISCONNECTED));
        }
        generation
    }

    /// Deactivates `generation` (or whatever is active for `None`) if it is still current,
    /// failing its in-flight commands and requests with `reason`.
    fn deactivate(&self, generation: Option<u64>, reason: &'static str) {
        let mut c = lock(&self.conn);
        match (&c.active, generation) {
            (Some((g, _)), Some(want)) if *g != want => return,
            (None, _) => return,
            _ => {}
        }
        c.active = None;
        let replies = std::mem::take(&mut c.replies);
        drop(c);
        for reply in replies.into_values() {
            let _ = reply.send(Err(Error::Transport(reason.into())));
        }
        // The extension's debugger sessions end with it.
        lock(&self.tabs).detached(None);
        let _ = self.notices.send(Notice::Disconnected(reason));
    }

    fn is_current(&self, generation: u64) -> bool {
        matches!(lock(&self.conn).active, Some((g, _)) if g == generation)
    }

    fn dispatch(&self, generation: u64, msg: RelayMsg) {
        // A replaced link may still flush a few frames; they belong to nobody now.
        if !self.is_current(generation) {
            return;
        }
        if let Some(e) = lock(&self.ext).as_mut() {
            e.last_seen = SystemTime::now();
        }
        match msg {
            RelayMsg::CdpResult { id, result, error } => {
                let Some(reply) = lock(&self.conn).replies.remove(&id) else {
                    return;
                };
                let res = match error {
                    Some(e) => Err(Error::Cdp {
                        code: e.code,
                        message: e.message,
                    }),
                    None => Ok(result.unwrap_or(Value::Null)),
                };
                let _ = reply.send(res);
            }
            RelayMsg::CdpEvent {
                tab_id,
                session_id,
                method,
                params,
            } => {
                let ev = Event {
                    session_id,
                    method,
                    params,
                };
                // No tab id: the tab attached last.
                let tabs = lock(&self.tabs);
                let tab = tab_id.or_else(|| tabs.attached.last().copied());
                if let Some(tx) = tab.and_then(|t| tabs.events.get(&t)) {
                    let _ = tx.send(ev.clone());
                }
                drop(tabs);
                let _ = self.events.send(ev);
            }
            RelayMsg::FileAccess { allowed } => *lock(&self.file_access) = Some(allowed),
            m @ (RelayMsg::AttentionFix { .. } | RelayMsg::AttentionDecline { .. }) => {
                let (RelayMsg::AttentionFix { id } | RelayMsg::AttentionDecline { id }) = m else {
                    return;
                };
                if lock(&self.attention).contains_key(&id) {
                    let _ = self.controls.send(m);
                } else {
                    tracing::debug!("relay: answer to unknown or finished attention {id}");
                }
            }
            RelayMsg::ConfirmAnswer {
                id,
                approve,
                remember,
            } => {
                if lock(&self.asks).contains_key(&id) {
                    let _ = self.answers.send((id, approve, remember));
                } else {
                    tracing::debug!("relay: answer to unknown or finished ask {id}");
                }
            }
            RelayMsg::Pong => {}
            RelayMsg::StatusAsk => {
                let status = lock(&self.status).clone();
                match status {
                    Some(f) => {
                        let _ = self.post(f());
                    }
                    None => tracing::debug!("relay: no status to answer status_ask with"),
                }
            }
            m @ (RelayMsg::Takeover { .. }
            | RelayMsg::Stop { .. }
            | RelayMsg::Policy { .. }
            | RelayMsg::DashboardOpen
            | RelayMsg::UpdateRun) => {
                let _ = self.controls.send(m);
            }
            m @ (RelayMsg::Attached { .. }
            | RelayMsg::Opened { .. }
            | RelayMsg::Detached { .. }
            | RelayMsg::Tabs { .. }
            | RelayMsg::Error { .. }) => {
                match &m {
                    RelayMsg::Attached { tab_id } => lock(&self.tabs).attached(*tab_id),
                    RelayMsg::Opened { tab_id } => {
                        let mut t = lock(&self.tabs);
                        t.agent.insert(*tab_id);
                        t.user.remove(tab_id);
                        t.attached(*tab_id);
                    }
                    RelayMsg::Detached { tab_id, .. } => lock(&self.tabs).detached(*tab_id),
                    _ => {}
                }
                let _ = self.notices.send(Notice::Msg(m));
            }
            other => tracing::debug!("relay: unexpected message from extension: {other:?}"),
        }
    }
}

async fn send_line<W: AsyncWrite + Unpin>(w: &mut W, msg: &RelayMsg) -> Result<()> {
    let mut out = serde_json::to_vec(msg)?;
    out.push(b'\n');
    w.write_all(&out).await?;
    w.flush().await?;
    Ok(())
}
