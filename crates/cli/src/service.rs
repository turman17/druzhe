//! Daemon state and the request handler. The socket server, and later the MCP server and the
//! dashboard, all call `Service::handle`; one Chrome connection is shared by every client.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant, UNIX_EPOCH};

use anyhow::{Context, Result, anyhow, bail};
use bagent_agent::{Agent, Task};
use bagent_cdp::{CdpTransport, WsTransport};
use bagent_core::{
    ActOutcome, Action, Browser, Confirm, Element, FILES_NOT_ATTACHED, Flow, Hold, Postcondition,
    Snapshot, SnapshotOpts, Step, Target, UPLOAD_REFUSED, upload_file,
};
use bagent_flow::{FlowStore, HealHook, NoHeal, Outcome, ReplayReport, Replayer};
use bagent_guard::{
    AuditLog, CaptchaKind, EffectsMemory, Guard, Guarded, Handover, NativeDialogConfirm,
    OriginAllowlist, Policy, ToolTiming, TrustedSites, TtyConfirm, Vault, VaultGrants,
    detect_captcha, irreversible_reason, wrap_untrusted,
};
use bagent_page::{CdpBrowser, UploadDirs};
use bagent_relay::{ExtRelay, RelayConfig};
use serde_json::{Value, json};
use tokio::sync::{Notify, broadcast, mpsc};

use crate::activity::{self, Activity};
use crate::api::{Command, Request, Response};
use crate::config::{ChromeMode, Config, Paths};
use crate::confirm::ConfirmHub;
use crate::connect::{self, Tab};
use crate::handover::{Attention, Fix, NOTICE_TIMEOUT, Notice};
use crate::lock;
use crate::record::{self, Live};

/// Where a command streams progress events (`druzhe run` steps) to the client.
pub type Events = mpsc::UnboundedSender<Value>;

/// How long an action waits for another client's action or run on the tab to finish.
const ACTION_WAIT: Duration = Duration::from_secs(30);

/// What the agent is told after the user did a step by hand on a page Chrome keeps from
/// extensions.
pub const DONE_BY_HAND: &str = "Chrome doesn't let extensions control this page, so the user \
    did this step by hand and pressed \"Done, continue\": don't repeat it; take a new snapshot \
    or switch to another tab and go on";

/// Starts the guard's refusal of an origin outside the allowlist (`OriginAllowlist::check_url`).
/// What an action that opened tabs says about them (ids only: their URLs come from the page).
fn opened_note(ids: &[String]) -> Option<String> {
    match ids {
        [] => None,
        [id] => Some(format!(
            "it opened a new tab {id}; this tab is unchanged: `tab_switch` to {id} to use it"
        )),
        ids => Some(format!(
            "it opened new tabs {}; this tab is unchanged: `tab_switch` to use one",
            ids.join(", ")
        )),
    }
}

const ORIGIN_BLOCKED: &str = "origin not in allowlist: ";

/// Starts the extension's refusal of a tab the user has not handed over (the router's
/// `NOT_ALLOWED`).
const EXT_NOT_ALLOWED: &str = "tab not allowed";

/// The extension's errors on a page Chrome keeps from extensions (chrome://, the Web Store).
fn restricted(msg: &str) -> bool {
    let m = msg.to_ascii_lowercase();
    [
        "cannot be scripted",
        "cannot access a chrome",
        "cannot access contents of",
    ]
    .iter()
    .any(|p| m.contains(p))
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Source {
    Direct(String),
    Extension,
}

/// Who a tab belongs to: the agent opened it, or the user handed it over (an attach, or the
/// extension's popup).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Owner {
    Agent,
    User,
}

impl Owner {
    fn as_str(self) -> &'static str {
        match self {
            Owner::Agent => "agent",
            Owner::User => "user",
        }
    }
}

/// A host act registered with Stop; unregisters itself when dropped.
struct StoppableAct {
    runs: activity::Runs,
    id: String,
    cancel: Arc<AtomicBool>,
}

impl Drop for StoppableAct {
    fn drop(&mut self) {
        lock(&self.runs).remove(&self.id);
    }
}

/// The key of the embedded browser (`set_browser`), which has no Chrome tab id.
const EMBEDDED: &str = "embedded";

/// One attached tab.
struct TabConn {
    tab: Option<Tab>,
    owner: Option<Owner>,
    /// What the page is driven over: the tab's relay view, or the browser WebSocket.
    cdp: Option<Arc<dyn CdpTransport>>,
    /// Flat session of the tab (direct only).
    session: Option<String>,
    browser: Arc<dyn Browser>,
    /// The same tab as `browser` when it is a real Chrome page (overlay toggle).
    page: Option<Arc<CdpBrowser>>,
    /// What an agent named it (`tab_open name=...`, `tab_rename`); unique among the tabs.
    name: Option<String>,
    /// The MCP session whose task opened or reused it, until that task ends.
    task: Option<String>,
    /// Opened with `keep`: no task's end closes it, and no `tab_open` reuses it.
    keep: bool,
}

/// One connection per source, with the tabs attached over it and the one the agent works in.
struct Conn {
    source: Option<Source>,
    /// The browser WebSocket (direct) or the relay, shared by every tab.
    cdp: Option<Arc<dyn CdpTransport>>,
    /// `Browser.getVersion` product, e.g. `Chrome/131.0.6778.86` (direct only).
    chrome_version: Option<String>,
    tabs: HashMap<String, TabConn>,
    /// The shared current tab: the CLI's, the dashboard's, and a session's until it opens or
    /// switches to its own.
    current: Option<String>,
    /// Each MCP session's own current tab, by session tag (`None`: it closed).
    own: HashMap<String, Option<String>>,
    /// The tab made current last, by anyone: the one the screencast shows.
    shown: Option<String>,
}

impl Conn {
    fn new(source: Option<Source>, cdp: Option<Arc<dyn CdpTransport>>) -> Self {
        Self {
            source,
            cdp,
            chrome_version: None,
            tabs: HashMap::new(),
            current: None,
            own: HashMap::new(),
            shown: None,
        }
    }

    /// The current tab of `session` (see [`session`]), else the shared one.
    fn current_in(&self, session: Option<&str>) -> Option<&String> {
        match session.and_then(|s| self.own.get(s)) {
            Some(own) => own.as_ref(),
            None => self.current.as_ref(),
        }
    }

    /// The current tab id of the request being served.
    fn current_id(&self) -> Option<&String> {
        self.current_in(session().as_deref())
    }

    fn cur(&self) -> Option<&TabConn> {
        self.current_id().and_then(|id| self.tabs.get(id))
    }

    /// Makes `id` current for the request's session only, else the shared current tab.
    fn make_current(&mut self, id: &str) {
        match session() {
            Some(s) => {
                self.own.insert(s, Some(id.to_string()));
            }
            None => self.current = Some(id.to_string()),
        }
        self.shown = Some(id.to_string());
    }

    /// Unsets every current tab that is no longer attached.
    fn drop_gone(&mut self) {
        let Conn {
            tabs,
            current,
            own,
            shown,
            ..
        } = self;
        for c in [current, shown].into_iter().chain(own.values_mut()) {
            if c.as_ref().is_some_and(|id| !tabs.contains_key(id)) {
                *c = None;
            }
        }
    }
}

/// Ref generations by tab: every snapshot renumbers a tab's refs and a navigation voids them.
/// Numbers are unique across tabs, so a ref from one tab never passes as another's, and one
/// session's snapshot leaves refs of another session's tab valid.
#[derive(Default)]
struct Generations {
    next: AtomicU64,
    tabs: Mutex<HashMap<String, u64>>,
}

impl Generations {
    /// Voids the refs of `tab`; returns its new generation.
    fn renew(&self, tab: &str) -> u64 {
        let g = self.next.fetch_add(1, Ordering::SeqCst) + 1;
        lock(&self.tabs).insert(tab.to_string(), g);
        g
    }

    fn of(&self, tab: &str) -> Option<u64> {
        lock(&self.tabs).get(tab).copied()
    }
}

/// The attached tab, counting its ref generations (see `Generations`), so an act on a ref
/// from an older generation can be refused.
/// Also refuses actions while the user drives the tab or has pressed Stop.
struct Counted {
    inner: Arc<dyn Browser>,
    generation: Arc<Generations>,
    /// The tab's id in `Conn::tabs`.
    tab: String,
    activity: Arc<Activity>,
}

impl Counted {
    fn check(&self) -> bagent_core::Result<()> {
        match self.activity.refusal(&self.tab, &task_now()) {
            Some(why) => Err(bagent_core::Error::Refused(why.into())),
            None => Ok(()),
        }
    }
}

#[async_trait::async_trait]
impl Browser for Counted {
    async fn snapshot(&self, opts: &SnapshotOpts) -> bagent_core::Result<Snapshot> {
        let s = self.inner.snapshot(opts).await?;
        self.generation.renew(&self.tab);
        Ok(s)
    }

    async fn act(&self, action: &Action) -> bagent_core::Result<ActOutcome> {
        self.check()?;
        let out = self.inner.act(action).await?;
        if out.navigated {
            self.generation.renew(&self.tab);
        }
        Ok(out)
    }

    async fn act_holding(
        &self,
        action: &Action,
        hold: &dyn Hold,
    ) -> bagent_core::Result<Option<ActOutcome>> {
        self.check()?;
        let out = self.inner.act_holding(action, hold).await?;
        if out.as_ref().is_some_and(|o| o.navigated) {
            self.generation.renew(&self.tab);
        }
        Ok(out)
    }

    async fn describe(&self, target: Option<&Target>) -> bagent_core::Result<Option<Element>> {
        self.inner.describe(target).await
    }

    async fn read_text(&self, scope: Option<&Target>) -> bagent_core::Result<String> {
        self.inner.read_text(scope).await
    }

    async fn url(&self) -> bagent_core::Result<String> {
        self.inner.url().await
    }

    async fn check(&self, cond: &Postcondition) -> bagent_core::Result<bool> {
        self.inner.check(cond).await
    }
}

/// Where a replay's tab actions run, by browser tab id.
#[async_trait::async_trait]
trait TabHost: Send + Sync {
    /// The current tab; `None` once it closed.
    async fn current(&self) -> Option<Arc<dyn Browser>>;
    /// Opens `url` in a new tab, makes it current and returns its id.
    async fn open(&self, url: &str) -> Result<String>;
    async fn switch(&self, id: &str) -> Result<()>;
    async fn close(&self, id: &str) -> Result<()>;
}

/// The browser a replay drives: each call goes to the current tab, and the tab actions
/// open, switch and close tabs by the flow's alias. `t1` is the tab current when the run
/// starts. With no current tab the URL reads `about:blank`, so a flow can still open or
/// switch after closing the tab it was in.
struct TabsBrowser<H> {
    host: H,
    /// Flow alias to browser tab id, for this run.
    aliases: Mutex<HashMap<String, String>>,
}

impl<H: TabHost> TabsBrowser<H> {
    fn new(host: H, home: Option<String>) -> Self {
        let aliases = home.map(|id| ("t1".to_string(), id)).into_iter().collect();
        Self {
            host,
            aliases: Mutex::new(aliases),
        }
    }

    async fn current(&self) -> bagent_core::Result<Arc<dyn Browser>> {
        self.host
            .current()
            .await
            .ok_or_else(|| bagent_core::Error::Other("no current tab: the flow closed it".into()))
    }

    fn id(&self, alias: &str) -> bagent_core::Result<String> {
        lock(&self.aliases).get(alias).cloned().ok_or_else(|| {
            bagent_core::Error::Other(format!("tab {alias:?} is not open in this run"))
        })
    }
}

fn tab_err(e: anyhow::Error) -> bagent_core::Error {
    bagent_core::Error::Other(format!("{e:#}"))
}

#[async_trait::async_trait]
impl<H: TabHost> Browser for TabsBrowser<H> {
    async fn snapshot(&self, opts: &SnapshotOpts) -> bagent_core::Result<Snapshot> {
        self.current().await?.snapshot(opts).await
    }

    async fn act(&self, action: &Action) -> bagent_core::Result<ActOutcome> {
        match action {
            Action::OpenTab { url, tab } => {
                let id = self.host.open(url).await.map_err(tab_err)?;
                lock(&self.aliases).insert(tab.clone(), id);
            }
            Action::SwitchTab { tab } => {
                self.host.switch(&self.id(tab)?).await.map_err(tab_err)?;
            }
            Action::CloseTab { tab } => {
                self.host.close(&self.id(tab)?).await.map_err(tab_err)?;
                lock(&self.aliases).remove(tab);
            }
            a => return self.current().await?.act(a).await,
        }
        // Another tab's refs, or none: the host's refs are void either way.
        Ok(ActOutcome {
            effects: Default::default(),
            url: self.url().await?,
            navigated: true,
            note: None,
        })
    }

    async fn act_holding(
        &self,
        action: &Action,
        hold: &dyn Hold,
    ) -> bagent_core::Result<Option<ActOutcome>> {
        match action {
            Action::OpenTab { .. } | Action::SwitchTab { .. } | Action::CloseTab { .. } => Ok(None),
            a => self.current().await?.act_holding(a, hold).await,
        }
    }

    async fn describe(&self, target: Option<&Target>) -> bagent_core::Result<Option<Element>> {
        self.current().await?.describe(target).await
    }

    async fn read_text(&self, scope: Option<&Target>) -> bagent_core::Result<String> {
        self.current().await?.read_text(scope).await
    }

    async fn url(&self) -> bagent_core::Result<String> {
        match self.host.current().await {
            Some(b) => b.url().await,
            None => Ok("about:blank".into()),
        }
    }

    async fn check(&self, cond: &Postcondition) -> bagent_core::Result<bool> {
        self.current().await?.check(cond).await
    }
}

enum TabOp {
    Open(String),
    Switch(String),
    Close(String),
}

/// A tab change the replay asks for, answered with the tab's id.
type TabReq = (TabOp, tokio::sync::oneshot::Sender<Result<String>>);

/// The service's tabs for a replay. The replay runs on another thread while `flow_run` holds
/// the tab, so tab changes go back to `flow_run` (see `Service::tab_op`).
struct ServiceTabs {
    conn: Arc<tokio::sync::Mutex<Option<Conn>>>,
    /// The run's MCP session: the replay runs on another thread, outside its `SESSION`.
    session: Option<String>,
    ops: mpsc::UnboundedSender<TabReq>,
}

impl ServiceTabs {
    async fn ask(&self, op: TabOp) -> Result<String> {
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.ops
            .send((op, tx))
            .map_err(|_| anyhow!("the run ended"))?;
        rx.await.context("the run ended")?
    }
}

#[async_trait::async_trait]
impl TabHost for ServiceTabs {
    async fn current(&self) -> Option<Arc<dyn Browser>> {
        let conn = self.conn.lock().await;
        let c = conn.as_ref()?;
        let id = c.current_in(self.session.as_deref())?;
        Some(c.tabs.get(id)?.browser.clone())
    }
    async fn open(&self, url: &str) -> Result<String> {
        self.ask(TabOp::Open(url.into())).await
    }
    async fn switch(&self, id: &str) -> Result<()> {
        self.ask(TabOp::Switch(id.into())).await.map(drop)
    }
    async fn close(&self, id: &str) -> Result<()> {
        self.ask(TabOp::Close(id.into())).await.map(drop)
    }
}

/// Loopback ports of our own services, which the agent, the screencast and recordings never
/// reach: the dashboard (this process's, or the one `druzhe ui` announced).
#[derive(Default)]
struct Fence {
    ui_port: Mutex<Option<u16>>,
    /// Where `druzhe ui` announces its port to other processes.
    announced: PathBuf,
}

impl Fence {
    fn ports(&self) -> Vec<u16> {
        let announced = std::fs::read_to_string(&self.announced)
            .ok()
            .and_then(|s| s.trim().parse::<u16>().ok());
        let mine = *lock(&self.ui_port);
        mine.into_iter().chain(announced).collect()
    }

    /// True when `url` is one of our own services.
    fn blocks(&self, url: &str) -> bool {
        bagent_guard::is_local_service(url, &self.ports())
    }
}

/// The screencast runs on the current tab: its transport and flat session (`None`: the
/// transport is rooted at the tab). Each tab has its own session (direct) or relay view
/// (extension), so a tab switch changes the key and restarts the cast. Never connects. A tab showing the dashboard
/// (navigated there after attach) is no target, so it is never cast or recorded.
struct ConnSource {
    conn: Arc<tokio::sync::Mutex<Option<Conn>>>,
    fence: Arc<Fence>,
}

#[async_trait::async_trait]
impl record::Source for ConnSource {
    async fn target(&self) -> Option<record::PageTarget> {
        self.cast().await.map(|(t, _)| t)
    }

    async fn cast(&self) -> Option<(record::PageTarget, Option<String>)> {
        let (target, browser, id) = {
            let conn = self.conn.lock().await;
            let c = conn.as_ref()?;
            let id = c.shown.clone()?;
            let t = c.tabs.get(&id)?;
            ((t.cdp.clone()?, t.session.clone()), t.browser.clone(), id)
        };
        let url = browser.url().await.ok()?;
        (!self.fence.blocks(&url)).then_some((target, Some(id)))
    }
}

/// Everything the service needs that tests swap out.
pub struct Parts {
    pub paths: Paths,
    pub config: Config,
    pub store: FlowStore,
    pub audit: AuditLog,
    pub vault: Vault,
    pub confirm: Arc<dyn Confirm>,
}

/// After an update: replaces this process with the new binary, same arguments. The sockets
/// close on exec, so the new process binds them again and the extension relinks. A dashboard
/// this process serves is served again on the same port with the same token (read back from
/// the runtime dir, see `ui::resumed`), so its open tab keeps working and no new one opens.
/// If exec fails, the daemon stops instead and the next client starts the new binary.
fn restart_as(bin: &Path, svc: &Service) {
    use std::os::unix::process::CommandExt;
    let mut cmd = std::process::Command::new(bin);
    cmd.args(std::env::args_os().skip(1));
    if svc.dashboard_url().is_some() {
        cmd.env(crate::ui::RESUME_ENV, "1");
    }
    let err = cmd.exec();
    tracing::warn!("restart on {}: {err}", bin.display());
    svc.request_shutdown();
}

/// How often the daemon looks at whether a release check is due.
const UPDATE_TICK: Duration = Duration::from_secs(60 * 60);

/// How often a restart for an update looks again whether the user is still busy.
const UPDATE_WAIT_POLL: Duration = Duration::from_secs(5);

/// A scheduled flow starting this many seconds from now (or that started within the last
/// half minute, before the schedule tick ran it) holds off a restart for an update.
const SCHEDULE_AHEAD_SECS: i64 = 5 * 60;
const SCHEDULE_BEHIND_SECS: i64 = 30;

/// How long to wait for the extension link before saying it is not connected: a little
/// more than the native host's 2 s retry.
const EXTENSION_GRACE: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, Default)]
pub struct AttachArgs {
    pub ws_url: Option<String>,
    pub port: Option<u16>,
    pub user_data_dir: Option<PathBuf>,
    pub extension: bool,
    pub tab: Option<String>,
    /// Asked by the MCP host (the model), not the user's own CLI.
    pub host: bool,
}

pub struct Service {
    pub paths: Paths,
    /// The config the process started with; Chrome mode and timeouts need a restart.
    pub config: Config,
    /// The config as last saved from the dashboard (see `reload_config`).
    live_config: Arc<std::sync::RwLock<Config>>,
    /// Held by every read-modify-write of config.toml (and profile.toml), so two writers
    /// never lose each other's change.
    config_write: Mutex<()>,
    /// `live_config`'s upload folders, which every attached page reads at upload time.
    upload_dirs: UploadDirs,
    store: FlowStore,
    audit: Arc<AuditLog>,
    /// The profile, read again whenever the user edits it.
    vault: std::sync::RwLock<Arc<Vault>>,
    confirm: Arc<dyn Confirm>,
    /// The extension, once its native host links in over the socket.
    relay: Arc<ExtRelay>,
    /// Shared with the screencast source, which reads the attached tab from it.
    conn: Arc<tokio::sync::Mutex<Option<Conn>>>,
    /// Approvals of profile keys on sites they are not bound to.
    grants: Arc<VaultGrants>,
    /// Learned approvals: what buttons do, and the user's choices for them.
    learned: Arc<EffectsMemory>,
    /// Our own services' ports: off limits to the agent and the screencast.
    fence: Arc<Fence>,
    /// Where confirmations are offered to the user (`open` only).
    hub: Option<Arc<ConfirmHub>>,
    active: Mutex<Instant>,
    shutdown: Notify,
    /// The one screencast of this process, shared by the dashboard and recordings.
    live: Arc<Live>,
    /// Cancel flags of the replays in flight, by run id (shared with `activity` for Stop).
    runs: activity::Runs,
    /// Steps, recaps and the user's Stop and Take over.
    activity: Arc<Activity>,
    next_run: AtomicU64,
    /// Overlay (the agent's cursor and dock) on attached tabs outside `druzhe run`: from
    /// `[chrome] overlay`, and an MCP host's `attach` may change it.
    host_overlay: AtomicBool,
    /// `[chrome] background`, shared with every attached page: never bring a tab to the front.
    quiet: Arc<AtomicBool>,
    /// What runs this service: "daemon", "ui" (`druzhe ui`) or "mcp" (`druzhe mcp`).
    mode: Mutex<&'static str>,
    /// The dashboard URL (with its token) under `druzhe ui`, for the extension's welcome.
    dashboard_url: Mutex<Option<String>>,
    /// Ref generations of the attached tabs.
    generation: Arc<Generations>,
    /// One action or run at a time on the tab, across MCP, CLI, dashboard and `druzhe run`.
    action: Arc<tokio::sync::Mutex<()>>,
    /// What holds `action`, for the busy error.
    holder: Mutex<String>,
    /// The human check the user is solving now (`handover`), and notices.
    attention: Arc<Attention>,
    /// How long an action waits for the user to fix a notice.
    notice_timeout: Mutex<Duration>,
    /// Where new releases are looked up (GitHub; a fake in tests).
    releases: Mutex<Arc<dyn crate::updates::Releases>>,
    /// How an update the user started is going: (progress, error).
    update: Mutex<(Option<String>, Option<String>)>,
    /// The release this process installed and has not restarted on yet (under `druzhe mcp`,
    /// until the agent reconnects): installing it again does nothing.
    installed: Mutex<Option<String>>,
    /// The agents' `druzhe mcp` sessions connected now, by tag; the daemon stays up while
    /// any is.
    sessions: Mutex<HashSet<String>>,
    /// Sessions that disconnected: their requests still queued are refused.
    closed: Mutex<HashSet<String>>,
    next_session: AtomicU64,
    /// GIF recordings in progress, by the session that started them.
    recordings: Mutex<HashMap<String, record::Recording>>,
    /// When each MCP session's last request started or ended, and how many are in flight:
    /// its task ends once it goes quiet with none.
    seen: Mutex<HashMap<String, (Instant, u32)>>,
    /// Sessions that disconnected, whose task ends at the next tick.
    ended: Mutex<Vec<String>>,
    /// The sessions whose task just ended (`end_task`), for their `druzhe mcp` to save it.
    task_ends: broadcast::Sender<String>,
    /// Held while a flow is saved, so a name or duplicate check and its insert are one step.
    saving: tokio::sync::Mutex<()>,
}

impl Service {
    pub fn from_parts(p: Parts) -> Self {
        let conn = Arc::new(tokio::sync::Mutex::new(None));
        let fence = Arc::new(Fence {
            announced: p.paths.ui_port_file(),
            ..Fence::default()
        });
        let live = Live::new(
            Arc::new(ConnSource {
                conn: conn.clone(),
                fence: fence.clone(),
            }),
            record::recordings_dir(&p.paths),
        );
        let relay = Arc::new(ExtRelay::new(RelayConfig::default()));
        relay.on_status_ask(crate::agents::relay_status);
        let audit = Arc::new(p.audit);
        let runs = Arc::default();
        let activity = Arc::new(Activity::new(
            relay.clone(),
            Arc::clone(&runs),
            activity::HOST_QUIET,
        ));
        // Steps are shown as they are audited, so a flow's recap always follows its steps.
        let (a, c) = (activity.clone(), conn.clone());
        audit.observe(move |e| a.step(e, ext_tab(&c)));
        let overlay = p.config.chrome.overlay;
        let background = p.config.chrome.background;
        let svc = Self {
            paths: p.paths,
            live_config: Arc::new(std::sync::RwLock::new(p.config.clone())),
            config_write: Mutex::default(),
            upload_dirs: Arc::new(std::sync::RwLock::new(p.config.guard.upload_dirs())),
            config: p.config,
            store: p.store,
            attention: Arc::new(Attention::new(relay.clone(), audit.clone())),
            audit,
            vault: std::sync::RwLock::new(Arc::new(p.vault)),
            confirm: p.confirm,
            relay,
            conn: conn.clone(),
            grants: Arc::new(VaultGrants::in_memory()),
            learned: Arc::new(EffectsMemory::in_memory()),
            fence,
            hub: None,
            active: Mutex::new(Instant::now()),
            shutdown: Notify::new(),
            live,
            runs,
            activity,
            next_run: AtomicU64::new(1),
            // Every mode draws the agent's cursor when `[chrome] overlay` is on, not only MCP.
            host_overlay: AtomicBool::new(overlay),
            quiet: Arc::new(AtomicBool::new(background)),
            mode: Mutex::new("daemon"),
            dashboard_url: Mutex::default(),
            generation: Arc::default(),
            action: Arc::default(),
            holder: Mutex::default(),
            notice_timeout: Mutex::new(NOTICE_TIMEOUT),
            // `open` sets GitHub; embedders and tests never reach the network for this.
            releases: Mutex::new(Arc::new(crate::updates::NoReleases)),
            update: Mutex::default(),
            installed: Mutex::default(),
            sessions: Mutex::default(),
            closed: Mutex::default(),
            next_session: AtomicU64::new(1),
            recordings: Mutex::default(),
            seen: Mutex::default(),
            ended: Mutex::default(),
            task_ends: broadcast::channel(64).0,
            saving: tokio::sync::Mutex::default(),
        };
        svc.push_settings();
        svc.publish_update();
        svc
    }

    /// The real daemon state: flow DB, audit log, vault and confirmation chain.
    pub async fn open(paths: Paths, config: Config) -> Result<Self> {
        std::fs::create_dir_all(&paths.data_dir)?;
        let db = format!("sqlite://{}", paths.flows_db().display());
        let store = FlowStore::open(&db).await.with_context(|| db.clone())?;
        let audit = AuditLog::open(&paths.audit_log())?;
        let profile = paths.profile();
        let vault = if profile.exists() {
            Vault::load(&profile)?
        } else {
            Vault::empty()
        };
        let timeout = Duration::from_secs(config.guard.confirm_timeout_secs);
        let hub = ConfirmHub::new(timeout, fallbacks(timeout));
        hub.set_native_dialog(config.approvals.native_dialog);
        hub.log_answers(paths.answers_log());
        let mut svc = Self::from_parts(Parts {
            paths,
            config,
            store,
            audit,
            vault,
            confirm: hub.clone(),
        });
        hub.set_popup(svc.relay.clone());
        svc.set_releases(Arc::new(crate::updates::GitHub));
        svc.hub = Some(hub);
        svc.grants = Arc::new(VaultGrants::load(&svc.paths.vault_grants())?);
        svc.learned = Arc::new(EffectsMemory::load(&svc.paths.learned())?);
        Ok(svc)
    }

    /// Asks by `hub` (as `open` does), so sessions get confirmations (tests).
    #[cfg(test)]
    pub(crate) fn with_hub(mut self, hub: Arc<ConfirmHub>) -> Self {
        self.hub = Some(hub);
        self
    }

    /// Screencasts and records from `live` (tests).
    #[cfg(test)]
    pub(crate) fn with_live(mut self, live: Arc<Live>) -> Self {
        self.live = live;
        self
    }

    /// Learned approvals, for listing and forgetting.
    pub fn learned(&self) -> &EffectsMemory {
        &self.learned
    }

    /// Where the dashboard and MCP elicitation subscribe to confirmations (`open` only).
    pub fn confirm_hub(&self) -> Option<Arc<ConfirmHub>> {
        self.hub.clone()
    }

    /// Uses `browser` as the attached tab, e.g. a test fake or an embedder's own connection.
    pub async fn set_browser(&self, browser: Arc<dyn Browser>) {
        let tab = TabConn {
            tab: None,
            owner: Some(Owner::User),
            cdp: None,
            session: None,
            browser: self.counted(browser, EMBEDDED),
            page: None,
            name: None,
            task: None,
            keep: false,
        };
        *self.conn.lock().await = Some(Conn {
            tabs: HashMap::from([(EMBEDDED.to_string(), tab)]),
            current: Some(EMBEDDED.to_string()),
            shown: Some(EMBEDDED.to_string()),
            ..Conn::new(None, None)
        });
    }

    /// Adds a fake tab next to the current one (tests of tab switching).
    #[cfg(test)]
    pub(crate) async fn add_test_tab(&self, id: &str, browser: Arc<dyn Browser>, agent: bool) {
        let t = TabConn {
            tab: Some(Tab {
                id: id.into(),
                ..Tab::default()
            }),
            owner: Some(if agent { Owner::Agent } else { Owner::User }),
            cdp: None,
            session: None,
            browser: self.counted(browser, id),
            page: None,
            name: None,
            task: None,
            keep: false,
        };
        let mut conn = self.conn.lock().await;
        conn.as_mut()
            .expect("set_browser first")
            .tabs
            .insert(id.into(), t);
    }

    /// The flow store, shared with in-process callers (MCP `flow_save` / `flow_heal`).
    pub fn store(&self) -> FlowStore {
        self.store.clone()
    }

    /// The `{{profile.<key>}}` names `profile.toml` defines. Names only, never values.
    pub fn profile_keys(&self) -> Vec<String> {
        self.vault().keys()
    }

    fn vault(&self) -> Arc<Vault> {
        self.vault
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Reads the profile file again after the user edited it; a missing file is no profile.
    fn reload_vault(&self) -> Result<()> {
        let path = self.paths.profile();
        let vault = if path.exists() {
            Vault::load(&path)?
        } else {
            Vault::empty()
        };
        *self.vault.write().unwrap_or_else(PoisonError::into_inner) = Arc::new(vault);
        Ok(())
    }

    /// A permissions change from the dashboard or the extension's "Any tab": saved to
    /// config.toml and applied at once. Only the dashboard and the relay's `Policy` reach this.
    pub fn put_permissions(&self, patch: Value) -> Result<()> {
        let patch: crate::permissions::Patch = serde_json::from_value(patch)?;
        let _w = self.config_write();
        let path = self.paths.config_file();
        let mut c = if path.exists() {
            Config::load(&path)?
        } else {
            self.live_config()
        };
        crate::permissions::apply(&mut c, patch, &self.paths.own_dirs())?;
        crate::ui::settings::save(&path, &c)?;
        self.reload_config(c);
        Ok(())
    }

    /// A profile value, for the user who pressed Show (never an agent).
    pub fn profile_value(&self, key: &str) -> Result<String> {
        crate::profile::value(&self.paths.profile(), key)
    }

    /// Sets a profile value for the user and applies it to the next action.
    pub fn set_profile(&self, key: &str, value: &str) -> Result<()> {
        let _w = self.config_write();
        crate::profile::set(&self.paths.profile(), key, value)?;
        self.reload_vault()?;
        Ok(())
    }

    /// Deletes a profile value for the user.
    pub fn delete_profile(&self, key: &str) -> Result<()> {
        let _w = self.config_write();
        crate::profile::delete(&self.paths.profile(), key)?;
        self.reload_vault()?;
        Ok(())
    }

    /// Uses `r` to look up new releases (tests).
    pub fn set_releases(&self, r: Arc<dyn crate::updates::Releases>) {
        *lock(&self.releases) = r;
    }

    fn checker(&self) -> crate::updates::Checker {
        crate::updates::Checker {
            path: self.paths.updates(),
            releases: lock(&self.releases).clone(),
        }
    }

    /// Versions, the last check and an update in progress, for the dashboard's Settings ›
    /// Updates. `extension_outdated`: an unpacked extension older than this program, which
    /// Chrome won't update.
    pub fn update_status(&self) -> Value {
        let cache = self.checker().cached();
        let mut st = crate::updates::status(&cache, crate::updates::CURRENT);
        st.available = self.pending(&cache).is_some();
        let (progress, error) = lock(&self.update).clone();
        let ext = self.relay.extension_info();
        let outdated = ext.as_ref().is_some_and(|e| {
            e.unpacked && crate::updates::is_newer(crate::updates::CURRENT, &e.version)
        });
        let c = self.live_config();
        json!({
            "current": st.current,
            "latest": st.latest,
            "url": st.url,
            "checked_at_ms": st.checked_at_ms,
            "available": st.available,
            "progress": progress,
            "error": error,
            "check": c.updates.check,
            "auto_install": c.updates.auto_install,
            "extension": ext.map(|e| json!({"version": e.version, "unpacked": e.unpacked})),
            "extension_outdated": outdated,
        })
    }

    /// Tells the extension and the dashboard about versions and an update in progress.
    fn publish_update(&self) {
        let cache = self.checker().cached();
        let newer = self.pending(&cache);
        let (progress, error) = lock(&self.update).clone();
        self.relay.set_update(bagent_core::relay::RelayMsg::Update {
            current: crate::updates::CURRENT.into(),
            url: newer.as_ref().and(cache.url.clone()),
            latest: newer,
            progress,
            error,
        });
        self.activity.emit_update(self.update_status());
    }

    /// Asks GitHub for the latest release when the last check is a day old (`force`: now).
    /// Nothing at all when `[updates] check` is off.
    pub async fn check_updates(&self, force: bool) -> Result<Value> {
        let enabled = self.live_config().updates.check;
        self.checker()
            .check(enabled, force, crate::updates::now_ms())
            .await?;
        self.publish_update();
        Ok(self.update_status())
    }

    /// Installs the newer release the way this binary was installed, then restarts this
    /// process on it (a `druzhe mcp` process says to reconnect instead). Only the user starts
    /// it: the dashboard, the extension's Update button, or `auto_install`.
    pub async fn run_update(self: &Arc<Self>) -> Result<()> {
        let cache = self.checker().cached();
        let latest = cache
            .newer(crate::updates::CURRENT)
            .map(String::from)
            .context("Druzhe is up to date")?;
        if self.pending(&cache).is_none() {
            bail!(
                "Druzhe {latest} is already installed; {}",
                if self.mode() == "mcp" {
                    "reconnect your agent's Druzhe to use it"
                } else {
                    "Druzhe restarts on it once the current task finishes"
                }
            );
        }
        {
            let mut u = lock(&self.update);
            if u.0.as_deref().is_some_and(|p| p.starts_with("Updating")) {
                bail!("an update is already running");
            }
            *u = (Some(format!("Updating to {latest}…")), None);
        }
        self.publish_update();
        let method = crate::updates::detect(
            &crate::updates::current_exe()?,
            &crate::updates::InstallEnv::from_env()?,
        );
        let res = crate::updates::install(&method, &format!("v{latest}")).await;
        let restart = match res {
            Ok(crate::updates::Outcome::Installed(bin)) if self.mode() == "mcp" => {
                *lock(&self.installed) = Some(latest.clone());
                *lock(&self.update) = (
                    Some(format!(
                        "Updated to {latest}. Your agent's Druzhe uses it once it reconnects \
                         (restart the agent or reconnect its MCP server)."
                    )),
                    None,
                );
                tracing::info!("updated to {latest} at {}", bin.display());
                None
            }
            Ok(crate::updates::Outcome::Installed(bin)) => {
                *lock(&self.installed) = Some(latest.clone());
                *lock(&self.update) = (Some(format!("Updated to {latest}; restarting")), None);
                Some(bin)
            }
            Ok(crate::updates::Outcome::Manual(say)) => {
                *lock(&self.update) = (None, Some(say));
                None
            }
            Err(e) => {
                *lock(&self.update) = (None, Some(format!("{e:#}")));
                None
            }
        };
        self.publish_update();
        if let Some(bin) = restart {
            // Held through exec: nothing new starts on the tab before the restart.
            let _tab = self.quiesce(&latest).await;
            // Let the extension and the dashboard hear it first; the extension relinks.
            tokio::time::sleep(Duration::from_millis(500)).await;
            restart_as(&bin, self);
        }
        Ok(())
    }

    /// The newer release, unless this process already installed it.
    fn pending(&self, cache: &crate::updates::Cache) -> Option<String> {
        let newer = cache.newer(crate::updates::CURRENT)?;
        (lock(&self.installed).as_deref() != Some(newer)).then(|| newer.to_string())
    }

    /// Waits until no action or run holds the tab (so no approval is open), no notice is open
    /// and no scheduled flow is about to start, then returns the tab's lock, so nothing new
    /// starts before the restart. Says it is waiting while it waits.
    async fn quiesce(&self, latest: &str) -> tokio::sync::OwnedMutexGuard<()> {
        let wait = || {
            *lock(&self.update) = (
                Some(format!(
                    "Updated to {latest}; restarting once the current task finishes"
                )),
                None,
            );
            self.publish_update();
        };
        loop {
            let g = match self.action.clone().try_lock_owned() {
                Ok(g) => g,
                Err(_) => {
                    wait();
                    self.action.clone().lock_owned().await
                }
            };
            if self.attention.open().is_empty() && !self.schedule_soon() {
                *lock(&self.holder) = "an update (Druzhe is restarting)".into();
                *lock(&self.update) = (Some(format!("Updated to {latest}; restarting")), None);
                self.publish_update();
                return g;
            }
            drop(g);
            wait();
            tokio::time::sleep(UPDATE_WAIT_POLL).await;
        }
    }

    /// A scheduled flow starts within the next few minutes, or just started.
    fn schedule_soon(&self) -> bool {
        schedule_soon_at(&self.schedules_file(), local_now())
    }

    /// Says why an update could not start (already running, up to date).
    pub fn update_failed(&self, error: String) {
        lock(&self.update).1 = Some(error);
        self.publish_update();
    }

    /// `auto_install`: the newer release, once per release, while nothing runs or waits.
    async fn auto_update(self: &Arc<Self>) {
        let c = self.live_config();
        if !c.updates.check || !c.updates.auto_install || !self.is_idle() {
            return;
        }
        let checker = self.checker();
        let mut cache = checker.cached();
        let Some(latest) = cache.newer(crate::updates::CURRENT).map(String::from) else {
            return;
        };
        if cache.auto_installed.as_deref() == Some(latest.as_str()) {
            return;
        }
        cache.auto_installed = Some(latest);
        if let Err(e) = cache.save(&checker.path) {
            tracing::warn!("updates: {e:#}");
            return;
        }
        if let Err(e) = self.run_update().await {
            tracing::warn!("auto update: {e:#}");
        }
    }

    /// No action or run on the tab (so no approval open), no notice open, and no request in
    /// the last minute.
    fn is_idle(&self) -> bool {
        self.action.try_lock().is_ok()
            && self.attention.open().is_empty()
            && self.idle_for() >= Duration::from_secs(60)
            && !self.schedule_soon()
    }

    /// Tells the extension what it shows and enforces: the approval mode and "Any tab".
    fn push_settings(&self) {
        let c = self.live_config();
        let mode = serde_json::to_value(c.approvals.mode).unwrap_or_default();
        self.relay
            .set_settings(mode.as_str().unwrap_or("ask"), c.chrome.any_tab);
    }

    /// The gear in the extension: the dashboard URL, serving a dashboard first if none runs.
    async fn open_dashboard(self: &Arc<Self>) {
        let url = crate::ui::open_for(self.clone())
            .await
            .map_err(|e| format!("{e:#}"));
        self.relay.dashboard(url);
    }

    /// Reported by `status`, and told to the extension.
    pub fn set_mode(&self, mode: &'static str) {
        *lock(&self.mode) = mode;
        self.relay
            .set_welcome(mode, lock(&self.dashboard_url).clone());
    }

    /// What runs this service: "daemon", "ui" or "mcp".
    pub fn mode(&self) -> &'static str {
        *lock(&self.mode)
    }

    /// The dashboard URL the extension's popup links to.
    pub fn set_dashboard_url(&self, url: String) {
        *lock(&self.dashboard_url) = Some(url.clone());
        self.relay.set_welcome(*lock(&self.mode), Some(url));
    }

    /// The dashboard URL, once this process serves one.
    pub fn dashboard_url(&self) -> Option<String> {
        lock(&self.dashboard_url).clone()
    }

    /// The extension relay, which the socket server hands `extension_link` connections.
    pub fn relay(&self) -> Arc<ExtRelay> {
        self.relay.clone()
    }

    fn counted(&self, inner: Arc<dyn Browser>, tab: &str) -> Arc<dyn Browser> {
        self.generation.renew(tab);
        Arc::new(Counted {
            inner,
            generation: self.generation.clone(),
            tab: tab.to_string(),
            activity: self.activity.clone(),
        })
    }

    /// Waits (up to `ACTION_WAIT`) until no other action or run is using the tab.
    pub async fn exclusive(&self, what: &str) -> Result<tokio::sync::OwnedMutexGuard<()>> {
        let g = match tokio::time::timeout(ACTION_WAIT, self.action.clone().lock_owned()).await {
            Ok(g) => g,
            Err(_) => bail!(
                "the tab is busy with {}; try again when it finishes",
                lock(&self.holder)
            ),
        };
        *lock(&self.holder) = what.to_string();
        // Waited for while its session disconnected: its task is over.
        self.check_session()?;
        Ok(g)
    }

    pub fn idle_for(&self) -> Duration {
        lock(&self.active).elapsed()
    }

    fn touch(&self) {
        *lock(&self.active) = Instant::now();
    }

    pub fn request_shutdown(&self) {
        self.shutdown.notify_one();
    }

    pub async fn shutdown_requested(&self) {
        self.shutdown.notified().await;
    }

    /// Registers an MCP session; returns its tag, which prefixes its request ids
    /// (`mcp-<tag>-<n>`, see [`session_of`]).
    pub fn session_opened(&self) -> String {
        self.touch();
        let tag = format!("s{}", self.next_session.fetch_add(1, Ordering::SeqCst));
        lock(&self.sessions).insert(tag.clone());
        tag
    }

    /// Ends session `tag`, dropping what it left running. Its requests still queued for the
    /// tab are refused (see `check_session`), so none acts after its task ended.
    pub fn session_closed(&self, tag: &str) {
        lock(&self.sessions).remove(tag);
        lock(&self.closed).insert(tag.to_string());
        lock(&self.recordings).remove(tag);
        lock(&self.seen).remove(tag);
        lock(&self.ended).push(tag.to_string());
        let (conn, tag) = (self.conn.clone(), tag.to_string());
        if let Ok(rt) = tokio::runtime::Handle::try_current() {
            rt.spawn(async move {
                if let Some(c) = conn.lock().await.as_mut() {
                    c.own.remove(&tag);
                }
            });
        }
        self.touch();
    }

    /// The MCP sessions connected now.
    pub fn sessions(&self) -> usize {
        lock(&self.sessions).len()
    }

    /// Refuses a request of an MCP session that has disconnected.
    fn check_session(&self) -> Result<()> {
        match session() {
            Some(tag) if lock(&self.closed).contains(&tag) => {
                bail!("this agent's Druzhe session closed; the request did not run")
            }
            _ => Ok(()),
        }
    }

    /// Tags of the sessions whose task ended from now on (see `end_task`).
    pub fn task_ends(&self) -> broadcast::Receiver<String> {
        self.task_ends.subscribe()
    }

    pub async fn handle(&self, req: Request) -> Response {
        self.handle_with(req, None).await
    }

    /// `handle`, with a sink for the progress events a command emits (`run` steps).
    pub async fn handle_with(&self, req: Request, events: Option<Events>) -> Response {
        self.touch();
        let res = match session_of(&req.id) {
            Some(tag) => {
                // Saving the task that ended is no new work for it, nor is a refused request.
                let counts = !matches!(req.cmd, Command::FlowAutoSave { .. })
                    && !lock(&self.closed).contains(tag);
                let _req = counts.then(|| InFlight::new(&self.seen, tag));
                let work = async {
                    self.check_session()?;
                    self.dispatch(&req.id, req.cmd, events).await
                };
                let halt = self.activity.halt_flag(&format!("act:{tag}"));
                SESSION
                    .scope(tag.to_string(), bagent_page::halting(halt, work))
                    .await
            }
            None => {
                let halt = self.activity.halt_flag(&activity::task_key(&req.id));
                bagent_page::halting(halt, self.dispatch(&req.id, req.cmd, events)).await
            }
        };
        self.touch();
        match self.reset_on_disconnect(res).await {
            Ok(data) => Response::ok(req.id, data),
            Err(e) => Response::err(req.id, format!("{e:#}")),
        }
    }

    async fn dispatch(&self, id: &str, cmd: Command, events: Option<Events>) -> Result<Value> {
        match cmd {
            Command::Status => self.status().await,
            Command::ExtensionReload => {
                self.relay.reload()?;
                // A reloading extension drops its link first; one that keeps it did not
                // reload (a build from before this message ignores it).
                let dropped = async {
                    while self.relay.is_connected() {
                        tokio::time::sleep(Duration::from_millis(100)).await;
                    }
                };
                if tokio::time::timeout(Duration::from_secs(5), dropped)
                    .await
                    .is_err()
                {
                    bail!(
                        "the extension did not reload: this build of it predates `extension \
                         reload`; reload it once in chrome://extensions"
                    );
                }
                let connected = self.relay.wait_connected(Duration::from_secs(15)).await;
                Ok(json!({"reloaded": true, "connected": connected}))
            }
            Command::Shutdown => {
                self.request_shutdown();
                Ok(json!({"stopping": true}))
            }
            Command::Attach {
                ws_url,
                port,
                user_data_dir,
                extension,
                tab,
            } => {
                self.attach(AttachArgs {
                    ws_url,
                    port,
                    user_data_dir,
                    extension,
                    tab,
                    host: id.starts_with(HOST_ID_PREFIX),
                })
                .await
            }
            Command::Tabs => self.tabs().await,
            Command::TabOpen {
                url,
                new,
                name,
                keep,
            } => {
                let _busy = self.exclusive("a tab change").await?;
                self.open_tab_held(&url, new || keep, name.as_deref(), keep)
                    .await
            }
            Command::TabSwitch { tab_id } => self.switch_tab(&tab_id).await,
            Command::TabClose { tab_id } => self.close_tab(&tab_id).await,
            Command::TabRename { tab_id, name } => self.rename_tab(&tab_id, name.as_deref()).await,
            Command::ExtensionLink => {
                bail!("extension_link is only served on the daemon socket, to the native host")
            }
            Command::UiStart { .. } => bail!("ui_start is only served on the daemon socket"),
            Command::Snapshot { opts } => self.snapshot(&opts).await,
            Command::Act {
                step,
                allow,
                generation,
            } => {
                let _busy = self.exclusive("another client's action").await?;
                if let (Some(Target::Ref(r)), Some(seen), Some(now)) =
                    (step.target(), generation, self.current_generation().await)
                    && seen != now
                {
                    bail!(
                        "stale ref {r}: the page was snapshotted again or navigated since, or \
                         the current tab changed (snapshot {seen}, now {now}); take a new snapshot"
                    );
                }
                // Stop cancels the act like a run, which withdraws its open question.
                let stop = self.stoppable_act();
                let task = task_id(id, "act");
                let (step, allow_, cancel, task_) = (&step, &allow, &stop.cancel, &task);
                let uploads = match step {
                    Action::Upload { paths, .. } => &paths[..],
                    _ => &[],
                };
                // A link or button may open its page in a new tab, leaving this one as it was.
                let tabs_before = match step {
                    Action::Click { .. } => Some(self.tab_ids().await),
                    _ => None,
                };
                let res = self
                    .fixable(
                        &task,
                        &allow,
                        None,
                        uploads,
                        self.notice_timeout(),
                        move || async move {
                            let g = self
                                .guard(allow_)?
                                .cancel_on(cancel.clone())
                                .wrap(self.browser().await?, task_.clone());
                            Ok(g.act(step).await?)
                        },
                    )
                    .await;
                match res {
                    Ok(mut out) => {
                        if let Some(before) = tabs_before {
                            let opened: Vec<String> =
                                self.tab_ids().await.difference(&before).cloned().collect();
                            if let Some(note) = opened_note(&opened) {
                                out.note = Some(match out.note.take() {
                                    Some(n) => format!("{n}; {note}"),
                                    None => note,
                                });
                            }
                        }
                        Ok(serde_json::to_value(out)?)
                    }
                    Err(_) if stop.cancel.load(Ordering::SeqCst) => bail!(activity::STOPPED),
                    Err(e) => Err(e),
                }
            }
            Command::Read { target } => self.read(target.as_ref()).await,
            Command::FlowList => self.flow_list().await,
            Command::FlowShow { name } => {
                let f = self.flow(&name).await?;
                let runs = self.store.runs(&f.id).await?;
                let mut v = serde_json::to_value(&f)?;
                v["runs"] = json!(runs.len());
                v["last_run_ok"] = json!(runs.last().map(|r| r.ok));
                Ok(v)
            }
            Command::FlowExport { name } => {
                let f = self.flow(&name).await?;
                Ok(json!({"json": self.store.export_json(&f.id).await?}))
            }
            Command::FlowImport { json } => {
                let f = self.store.import_json(&json).await?;
                Ok(json!({"id": f.id, "name": f.name, "version": f.version}))
            }
            Command::FlowDelete { name } => {
                let f = self.flow(&name).await?;
                Ok(json!({"deleted": self.store.delete(&f.id).await?, "name": f.name}))
            }
            Command::LearnedList => Ok(json!({"learned": self.learned.list()})),
            Command::LearnedForget { key } => {
                if !self.learned.forget(&key)? {
                    bail!("nothing remembered as {key:?}; see `druzhe learned list`");
                }
                Ok(json!({"forgotten": key}))
            }
            Command::FlowRun { name, vars, allow } => {
                self.flow_run(id, &name, vars.into_iter().collect(), &allow)
                    .await
            }
            Command::Run(args) => {
                let _busy = self.exclusive("a `druzhe run` task").await?;
                crate::run::run(self, id, args, events).await
            }
            Command::Session { .. } => bail!("session is only served on the daemon socket"),
            Command::SnapshotRaw { opts } => {
                let (s, generation) = self.snapshot_gen(&opts).await?;
                Ok(json!({"snapshot": s, "generation": generation}))
            }
            Command::ReadRaw { target } => {
                let (url, text) = self.read_raw(target.as_ref()).await?;
                Ok(json!({"url": url, "text": text}))
            }
            Command::CurrentTab => Ok(json!({"id": self.current_tab_id().await})),
            Command::Overlay { on } => {
                self.set_host_overlay(on).await;
                Ok(json!({"overlay": on}))
            }
            Command::WaitForUser { reason, timeout_s } => {
                let timeout = Duration::from_secs(timeout_s);
                let task = task_id(id, "act");
                let solved = self.handover(reason.as_deref(), timeout, &task).await?;
                Ok(json!({"solved": solved}))
            }
            Command::Timing(mut t) => {
                if t.task_id.is_empty() {
                    t.task_id = task_id(id, "act");
                }
                self.record_timing(t);
                Ok(json!({}))
            }
            Command::CheckUrl { url } => {
                self.guard(&[])?.check_url(&url)?;
                Ok(json!({"allowed": true}))
            }
            Command::FlowSave {
                name,
                steps,
                url_patterns,
                vars,
                overwrite,
                version,
            } => {
                self.flow_save(&name, steps, url_patterns, vars, overwrite, version)
                    .await
            }
            Command::FlowAutoSave {
                name,
                steps,
                url_patterns,
                vars,
            } => self.flow_auto_save(&name, steps, url_patterns, vars).await,
            Command::FlowHeal {
                name,
                index,
                version,
                step,
            } => self.flow_heal(&name, index, version, *step).await,
            Command::RecordStart { name } => {
                let tag = session_of(id).unwrap_or(id).to_string();
                // Only the requester's tab: the screencast follows whichever tab anyone made
                // current last, which may be another session's.
                let tab = self.current_tab_id().await;
                let mut recs = lock(&self.recordings);
                if let Some(r) = recs.get(&tag) {
                    bail!("already recording to {}", r.path().display());
                }
                let r = self.live.record_tab(&name, tab)?;
                let path = r.path().to_path_buf();
                recs.insert(tag, r);
                Ok(json!({"recording": true, "path": path}))
            }
            Command::RecordStop => {
                let tag = session_of(id).unwrap_or(id);
                let r = lock(&self.recordings)
                    .remove(tag)
                    .ok_or_else(|| anyhow!("not recording; call record_start first"))?;
                Ok(json!({"path": r.stop().await?}))
            }
        }
    }

    /// Stores recorded `steps` as flow `name`: a new flow, or with `overwrite` a new version
    /// of the one at `version`.
    async fn flow_save(
        &self,
        name: &str,
        steps: Vec<Step>,
        patterns: Vec<String>,
        vars: Vec<String>,
        overwrite: bool,
        version: Option<u32>,
    ) -> Result<Value> {
        let _saving = self.saving.lock().await;
        self.flow_save_held(name, steps, patterns, vars, overwrite, version)
            .await
    }

    /// `flow_save` for a caller that holds `saving`.
    async fn flow_save_held(
        &self,
        name: &str,
        steps: Vec<Step>,
        patterns: Vec<String>,
        vars: Vec<String>,
        overwrite: bool,
        version: Option<u32>,
    ) -> Result<Value> {
        let version = match self.store.by_name(name).await? {
            Some(f) if !overwrite => bail!(
                "a flow named {:?} exists (version {}); pick another name, or pass \
                 overwrite=true with version={} to replace it",
                f.name,
                f.version,
                f.version
            ),
            Some(f) => {
                let expected =
                    version.ok_or_else(|| anyhow!("overwrite needs the version being replaced"))?;
                self.store
                    .replace_if(&f.id, expected, steps, &patterns, &vars)
                    .await
                    .with_context(|| {
                        format!(
                            "flow {:?} is at version {}, not {expected}",
                            f.name, f.version
                        )
                    })?
                    .version
            }
            None => {
                let now = bagent_agent::unix_now();
                let flow = Flow {
                    id: bagent_agent::new_id(name),
                    name: name.into(),
                    version: 1,
                    url_patterns: patterns,
                    vars,
                    steps,
                    created_at: now,
                    updated_at: now,
                };
                self.store.insert(&flow).await?;
                1
            }
        };
        Ok(json!({"name": name, "version": version}))
    }

    /// Stores a host task as a new flow, unless a flow already replays the same way: the same
    /// steps (actions, locators, postconditions; typed values are vars by now, so a repeat
    /// with other values is the same flow) on the same pages. Returns the flow's name and
    /// version, or `duplicate`: the flow it repeats.
    async fn flow_auto_save(
        &self,
        name: &str,
        steps: Vec<Step>,
        patterns: Vec<String>,
        vars: Vec<String>,
    ) -> Result<Value> {
        let steps = self.masked(&steps)?;
        let _saving = self.saving.lock().await;
        if let Some(f) = self
            .store
            .list()
            .await?
            .into_iter()
            .find(|f| f.steps == steps && f.url_patterns == patterns)
        {
            return Ok(json!({"duplicate": f.name}));
        }
        let mut unique = name.to_string();
        for n in 2.. {
            if self.store.by_name(&unique).await?.is_none() {
                break;
            }
            unique = format!("{name} ({n})");
        }
        self.flow_save_held(&unique, steps, patterns, vars, false, None)
            .await
    }

    /// `steps` with every profile value in them (as typed, or URL-encoded in a page address)
    /// put back as its `{{profile.key}}`: what the host typed itself is never stored.
    fn masked(&self, steps: &[Step]) -> Result<Vec<Step>> {
        let vault = self.vault();
        let encoded: Vec<(String, String)> = vault
            .keys()
            .into_iter()
            .filter_map(|k| {
                let p = format!("{{{{profile.{k}}}}}");
                let v = vault.resolve_str(&p).ok()?.expose().clone();
                Some((v, p))
            })
            .flat_map(|(v, p)| {
                let forms = crate::mcp::encodings(&v).into_iter().skip(1);
                forms.map(move |f| (f, p.clone()))
            })
            .collect();
        crate::mcp::map_values(steps, &mut |s| {
            *s = vault.mask(s);
            for (f, p) in &encoded {
                if s.contains(f.as_str()) {
                    *s = s.replace(f.as_str(), p);
                }
            }
        })
    }

    /// Replaces step `index` of flow `name` at `version`. A heal never drops the confirmation
    /// an irreversible step had; `apply_heals` also re-classifies and checks the version
    /// atomically.
    async fn flow_heal(
        &self,
        name: &str,
        index: usize,
        version: u32,
        mut step: Step,
    ) -> Result<Value> {
        let flow = self.flow(name).await?;
        if flow.version != version {
            bail!(
                "flow {:?} is at version {}, not {}; run flow_run again",
                flow.name,
                flow.version,
                version
            );
        }
        let old = flow
            .steps
            .get(index)
            .ok_or_else(|| anyhow!("flow {:?} has no step {}", flow.name, index))?;
        step.irreversible |= old.irreversible;
        let healed = bagent_flow::apply_heals(
            &self.store,
            &flow.id,
            version,
            vec![(index, step)],
            &irreversible_reason,
        )
        .await?;
        Ok(json!({"name": healed.name, "version": healed.version}))
    }

    async fn status(&self) -> Result<Value> {
        let conn = self.conn.lock().await;
        let transport = conn.as_ref().map(|c| match &c.source {
            Some(Source::Direct(_)) => "direct",
            Some(Source::Extension) => "extension",
            None => "embedded",
        });
        Ok(json!({
            "pid": std::process::id(),
            "mode": *lock(&self.mode),
            "connected": conn.is_some(),
            "transport": transport,
            "tab": conn.as_ref().and_then(|c| c.cur()?.tab.clone()),
            "chrome": conn.as_ref().and_then(|c| match &c.source {
                Some(Source::Direct(ws)) => Some(json!({
                    "version": c.chrome_version,
                    "endpoint": ws,
                })),
                _ => None,
            }),
            "extension": self.extension_status(),
            "socket": self.paths.socket(),
            "flows_db": self.paths.flows_db(),
            "idle_secs": self.idle_for().as_secs(),
            "version": crate::updates::CURRENT,
            "sessions": self.sessions(),
        }))
    }

    /// The extension as status reports it: connected only while a link is up and has said
    /// hello; `host_installed` once `druzhe setup` wrote a host manifest.
    pub fn extension_status(&self) -> Value {
        let ext = self.relay.extension_info();
        json!({
            "connected": self.relay.is_connected(),
            "version": ext.as_ref().map(|e| e.version.clone()),
            "last_seen": ext.and_then(|e| {
                e.last_seen.duration_since(UNIX_EPOCH).ok().map(|d| d.as_secs())
            }),
            "host_installed": crate::setup::host_installed(),
        })
    }

    /// Where to connect. A direct connection goes only to a Chrome on this machine.
    async fn source(&self, a: &AttachArgs) -> Result<Source> {
        let source = self.source_unchecked(a).await?;
        if let Source::Direct(ws) = &source {
            check_loopback_ws(ws)?;
        }
        Ok(source)
    }

    async fn source_unchecked(&self, a: &AttachArgs) -> Result<Source> {
        if let Some(ws) = &a.ws_url {
            return Ok(Source::Direct(ws.clone()));
        }
        if let Some(port) = a.port {
            return Ok(Source::Direct(connect::ws_from_port(port).await?));
        }
        let mode = if a.extension {
            ChromeMode::Extension
        } else {
            self.config.chrome.mode
        };
        let dir = a
            .user_data_dir
            .as_deref()
            .or(self.config.chrome.user_data_dir.as_deref());
        // Right after this process took the socket the native host is still relinking.
        let ext_ready = || self.relay.wait_connected(EXTENSION_GRACE);
        match mode {
            ChromeMode::Direct => Ok(Source::Direct(bagent_cdp::discover(dir)?)),
            ChromeMode::Extension if ext_ready().await => Ok(Source::Extension),
            ChromeMode::Extension => bail!("extension not connected: {}", extension_hint()),
            ChromeMode::Auto => match bagent_cdp::discover(dir) {
                Ok(ws) => Ok(Source::Direct(ws)),
                // Without `druzhe setup` no extension can link: fail at once.
                Err(_) if crate::setup::host_installed() && ext_ready().await => {
                    Ok(Source::Extension)
                }
                Err(e) => Err(anyhow!("{e}; or use the extension: {}", extension_hint())),
            },
        }
    }

    /// Ids of the open tabs Druzhe can see; empty when not connected (best effort).
    async fn tab_ids(&self) -> std::collections::HashSet<String> {
        let mut conn = self.conn.lock().await;
        let Ok((source, cdp)) = self.ensure_link(&mut conn).await else {
            return Default::default();
        };
        match self.list_tabs(&source, cdp.as_ref()).await {
            Ok(tabs) => tabs.into_iter().map(|t| t.id).collect(),
            Err(_) => Default::default(),
        }
    }

    async fn list_tabs(&self, source: &Source, cdp: &dyn CdpTransport) -> Result<Vec<Tab>> {
        match source {
            Source::Direct(_) => connect::direct_tabs(cdp).await,
            Source::Extension => Ok(self
                .relay
                .list_tabs()
                .await?
                .into_iter()
                .map(Tab::from)
                .collect()),
        }
    }

    /// Connects (reusing the open connection when the source is the same, since auto-connect
    /// asks the user to Allow every new one) and attaches to the chosen tab. Waits for any
    /// action or run on the current tab to finish first.
    pub async fn attach(&self, a: AttachArgs) -> Result<Value> {
        let _busy = self.exclusive("an attach").await?;
        self.connect(a).await
    }

    async fn connect(&self, a: AttachArgs) -> Result<Value> {
        let source = self.source(&a).await?;
        let mut conn = self.conn.lock().await;
        let cdp = self.link(&mut conn, &source).await?;
        let tabs = self.list_tabs(&source, cdp.as_ref()).await?;
        // Our own dashboard pages are never attached (the model could approve its own
        // confirmations there).
        let tabs = self.visible(tabs);
        let adopted = match source {
            Source::Extension => self.relay.adopted().map(|id| id.to_string()),
            Source::Direct(_) => None,
        };
        let tab = connect::pick_tab(&tabs, a.tab.as_deref(), adopted.as_deref())?.clone();
        let c = conn.as_mut().context("not connected")?;
        if !c.tabs.contains_key(&tab.id) {
            // The host naming a tab follows the same rule as a switch: the extension enforces
            // its policy on attach; direct mode needs any_tab (the user's own CLI hands over).
            if a.host
                && a.tab.is_some()
                && matches!(source, Source::Direct(_))
                && !self.any_tab(&source)
            {
                bail!(
                    "tab not allowed: open your own with tab_open, have the user attach it \
                     (`druzhe attach --tab {}`), or set `[chrome] any_tab = true`",
                    tab.id
                );
            }
            // Direct: a tab the user attached is theirs. Extension: as the extension says.
            let owner = match source {
                Source::Direct(_) => Some(Owner::User),
                Source::Extension => None,
            };
            let t = self.attach_tab(&source, &cdp, tab.clone(), owner).await?;
            c.tabs.insert(tab.id.clone(), t);
        }
        // The tab the user attaches is everyone's until they open or switch to their own; an
        // agent's attach is its own session's only, never another session's current tab.
        if !a.host {
            c.current = Some(tab.id.clone());
        }
        c.make_current(&tab.id);
        let transport = match source {
            Source::Direct(_) => "direct",
            Source::Extension => "extension",
        };
        tracing::info!(transport, tab = %tab.id, "attached");
        Ok(json!({"transport": transport, "tab": tab, "tabs": tabs}))
    }

    /// The connection to `source`: the open one, else a new one (dropping the tabs of
    /// another source).
    async fn link(
        &self,
        conn: &mut Option<Conn>,
        source: &Source,
    ) -> Result<Arc<dyn CdpTransport>> {
        if let Some(c) = conn.as_ref().filter(|c| c.source.as_ref() == Some(source))
            && let Some(cdp) = &c.cdp
        {
            return Ok(cdp.clone());
        }
        let cdp: Arc<dyn CdpTransport> = match source {
            Source::Direct(ws) => Arc::new(
                WsTransport::connect(ws)
                    .await
                    .context("connect to Chrome (did you click Allow?)")?,
            ),
            Source::Extension => self.relay.clone(),
        };
        let chrome_version = match source {
            Source::Direct(_) => chrome_version(cdp.as_ref()).await,
            Source::Extension => None,
        };
        *conn = Some(Conn {
            chrome_version,
            ..Conn::new(Some(source.clone()), Some(cdp.clone()))
        });
        Ok(cdp)
    }

    /// The open connection, else one to the configured source with no tab attached yet.
    async fn ensure_link(
        &self,
        conn: &mut Option<Conn>,
    ) -> Result<(Source, Arc<dyn CdpTransport>)> {
        if let Some(c) = conn.as_ref() {
            return match (&c.source, &c.cdp) {
                (Some(s), Some(cdp)) => Ok((s.clone(), cdp.clone())),
                _ => bail!("tabs need a Chrome connection; run `druzhe attach`"),
            };
        }
        let source = self.source(&AttachArgs::default()).await?;
        let cdp = self.link(conn, &source).await?;
        Ok((source, cdp))
    }

    /// Attaches the debugger to `tab` and readies its page (upload dirs, overlay).
    async fn attach_tab(
        &self,
        source: &Source,
        cdp: &Arc<dyn CdpTransport>,
        tab: Tab,
        owner: Option<Owner>,
    ) -> Result<TabConn> {
        let (tab_cdp, page, session, owner) = match source {
            Source::Direct(_) => {
                let s = connect::attach_target(cdp.as_ref(), &tab.id).await?;
                let b = CdpBrowser::attach(cdp.clone(), Some(&s)).await?;
                (cdp.clone(), b, Some(s), owner)
            }
            Source::Extension => {
                let id: i64 = tab.id.parse().context("extension tab id")?;
                // A tab the extension opened (or the user attached) is attached already.
                if !self.relay.attached_tabs().contains(&id) {
                    self.relay.attach(id).await?;
                }
                let owner = if self.relay.agent_tabs().contains(&id) {
                    Some(Owner::Agent)
                } else if self.relay.user_tabs().contains(&id) {
                    Some(Owner::User)
                } else {
                    owner
                };
                // chrome.debugger addresses the tab root without a session id.
                let view: Arc<dyn CdpTransport> = Arc::new(self.relay.tab(id));
                let b = CdpBrowser::attach(view.clone(), None).await?;
                (view, b, None, owner)
            }
        };
        let page = Arc::new(page);
        page.share_upload_dirs(self.upload_dirs.clone()).await;
        page.share_quiet(self.quiet.clone()).await;
        if self.host_overlay()
            && let Err(e) = page.set_overlay(true).await
        {
            tracing::warn!("overlay: {e}");
        }
        // The dock's Stop on this page, for as long as the page is attached.
        let (mut stops, weak) = (page.dock_stops(), Arc::downgrade(&page));
        let (activity, tab_id) = (self.activity.clone(), tab.id.clone());
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    pressed = stops.next() => {
                        if !pressed {
                            return;
                        }
                        activity.stop_tab(&tab_id);
                    }
                    () = tokio::time::sleep(Duration::from_secs(30)) => {}
                }
                if weak.strong_count() == 0 {
                    return;
                }
            }
        });
        Ok(TabConn {
            browser: self.counted(page.clone(), &tab.id),
            tab: Some(tab),
            owner,
            cdp: Some(tab_cdp),
            session,
            page: Some(page),
            name: None,
            task: None,
            keep: false,
        })
    }

    /// Opens `url` in a new agent-owned tab (the Druzhe group with the extension) and makes
    /// it current.
    pub async fn open_tab(&self, url: &str) -> Result<Value> {
        let _busy = self.exclusive("a tab change").await?;
        self.open_tab_held(url, true, None, false).await
    }

    /// Opens `url` for a caller that already holds the tab (`exclusive`): in an idle Druzhe
    /// tab of the same site (see `reuse_tab`) unless `new`, else in a new tab, which `keep`
    /// keeps open after the task.
    async fn open_tab_held(
        &self,
        url: &str,
        new: bool,
        name: Option<&str>,
        keep: bool,
    ) -> Result<Value> {
        let name = name.map(tab_name).transpose()?;
        let name = name.as_deref();
        self.fixable(
            "tab_open",
            &[],
            None,
            &[],
            self.notice_timeout(),
            move || async move {
                if !new && let Some(v) = self.reuse_tab(url, name).await? {
                    return Ok(v);
                }
                self.open_tab_once(url, name, keep).await
            },
        )
        .await
    }

    /// Navigates an idle Druzhe tab of `url`'s site to `url` and makes it current: one the
    /// agent opened that is nobody's current tab, no other task's and not kept. `None` if there
    /// is none.
    async fn reuse_tab(&self, url: &str, name: Option<&str>) -> Result<Option<Value>> {
        self.guard(&[])?.check_url(url)?;
        let Some(site) = site_of(url) else {
            return Ok(None);
        };
        let me = session();
        let mut conn = self.conn.lock().await;
        let Some(c) = conn.as_mut() else {
            return Ok(None);
        };
        self.prune(c);
        let (Some(source), Some(cdp)) = (c.source.clone(), c.cdp.clone()) else {
            return Ok(None);
        };
        let urls: HashMap<String, String> = self
            .list_tabs(&source, cdp.as_ref())
            .await?
            .into_iter()
            .map(|t| (t.id, t.url))
            .collect();
        let current = |id: &String| {
            c.current.as_ref() == Some(id) || c.own.values().any(|o| o.as_ref() == Some(id))
        };
        let Some(id) = c
            .tabs
            .iter()
            .filter(|(id, t)| {
                t.owner == Some(Owner::Agent)
                    && !t.keep
                    && (t.task.is_none() || t.task == me)
                    && !current(id)
                    && !self.activity.is_taken(id)
                    && urls.get(*id).and_then(|u| site_of(u)).as_ref() == Some(&site)
            })
            .map(|(id, _)| id.clone())
            .min()
        else {
            return Ok(None);
        };
        if let Some(n) = name {
            name_free(c, n, Some(&id))?;
        }
        let browser = c.tabs[&id].browser.clone();
        drop(conn);
        if urls.get(&id).map(String::as_str) != Some(url) {
            browser.act(&Action::Navigate { url: url.into() }).await?;
        }
        let mut conn = self.conn.lock().await;
        let c = conn.as_mut().context("not connected")?;
        let t = c
            .tabs
            .get_mut(&id)
            .with_context(|| format!("tab {id} closed while it was being reused"))?;
        t.task = me;
        if let Some(n) = name {
            t.name = Some(n.to_string());
        }
        let tab = Tab {
            id: id.clone(),
            url: url.to_string(),
            owner: Some(Owner::Agent.as_str().into()),
            allowed: true,
            current: true,
            name: t.name.clone(),
            ..Tab::default()
        };
        c.make_current(&id);
        if !self.live_config().chrome.background {
            front(c, &self.relay, &id).await;
        }
        self.sync_group_label(c);
        Ok(Some(json!({"tab": tab, "reused": true})))
    }

    async fn open_tab_once(&self, url: &str, name: Option<&str>, keep: bool) -> Result<Value> {
        self.guard(&[])?.check_url(url)?;
        let mut conn = self.conn.lock().await;
        if let (Some(n), Some(c)) = (name, conn.as_ref()) {
            name_free(c, n, None)?;
        }
        let (source, cdp) = self.ensure_link(&mut conn).await?;
        let id = match &source {
            Source::Direct(_) => {
                let background = self.live_config().chrome.background;
                bagent_cdp::create_target_with(cdp.as_ref(), url, background).await?
            }
            // Working in the background, its tab opens behind the user's.
            Source::Extension => {
                let active = !self.live_config().chrome.background;
                self.relay.open_tab(url, active).await?.to_string()
            }
        };
        let tab = Tab {
            id: id.clone(),
            url: url.to_string(),
            owner: Some(Owner::Agent.as_str().into()),
            allowed: true,
            current: true,
            name: name.map(String::from),
            ..Tab::default()
        };
        let mut t = self
            .attach_tab(&source, &cdp, tab.clone(), Some(Owner::Agent))
            .await?;
        t.name = tab.name.clone();
        t.task = session();
        t.keep = keep;
        let page = t.page.clone();
        let c = conn.as_mut().context("not connected")?;
        c.tabs.insert(id.clone(), t);
        c.make_current(&id);
        self.sync_group_label(c);
        drop(conn);
        // The new tab starts on about:blank: without this, a read right after sees nothing.
        if let Some(p) = page.filter(|_| url != "about:blank") {
            p.wait_opened().await;
        }
        Ok(json!({"tab": tab}))
    }

    /// Makes `id` the current tab, attaching it first if it is allowed: the agent's own,
    /// one the user handed over, or any with `any_tab`. Brings it to the front.
    pub async fn switch_tab(&self, id: &str) -> Result<Value> {
        let _busy = self.exclusive("a tab change").await?;
        self.switch_tab_held(id).await
    }

    /// `switch_tab` for a caller that already holds the tab (`exclusive`).
    async fn switch_tab_held(&self, id: &str) -> Result<Value> {
        let id = self.tab_named(id).await;
        self.switch_tab_within(&id, self.notice_timeout()).await
    }

    /// The id of the tab named `id`, else `id` itself.
    async fn tab_named(&self, id: &str) -> String {
        match self.conn.lock().await.as_ref() {
            Some(c) => named(c, id),
            None => id.to_string(),
        }
    }

    /// Names (or with `None`, unnames) a tab Druzhe uses.
    async fn rename_tab(&self, id: &str, name: Option<&str>) -> Result<Value> {
        let name = name
            .filter(|n| !n.trim().is_empty())
            .map(tab_name)
            .transpose()?;
        let mut conn = self.conn.lock().await;
        let c = conn.as_mut().context("not connected")?;
        let id = named(c, id);
        if let Some(n) = &name {
            name_free(c, n, Some(&id))?;
        }
        let t = c.tabs.get_mut(&id).with_context(|| {
            format!("tab {id:?} is not one Druzhe uses: tab_switch to it first")
        })?;
        t.name = name.clone();
        self.sync_group_label(c);
        Ok(json!({"tab": id, "name": name}))
    }

    /// The Druzhe tab group is labelled with the tab's name while Druzhe has one tab of its
    /// own and it is named (extension only).
    fn sync_group_label(&self, c: &Conn) {
        if c.source != Some(Source::Extension) {
            return;
        }
        let mut ours = c.tabs.values().filter(|t| t.owner == Some(Owner::Agent));
        let label = match (ours.next(), ours.next()) {
            (Some(t), None) => t.name.clone(),
            _ => None,
        };
        self.relay
            .notify(bagent_core::relay::RelayMsg::GroupLabel { label });
    }

    /// The sessions whose task ended since the last call: disconnected, or no request for
    /// `quiet` (`[daemon] task_idle_secs`: the host is done, or left).
    fn ended_tasks(&self, quiet: Duration) -> Vec<String> {
        let mut ended = std::mem::take(&mut *lock(&self.ended));
        lock(&self.seen).retain(|tag, (at, busy)| {
            let done = *busy == 0 && at.elapsed() >= quiet;
            if done {
                ended.push(tag.clone());
            }
            !done
        });
        ended
    }

    /// Ends session `tag`'s task: its `druzhe mcp` is told (it saves the task as a flow), and
    /// the tabs it opened close (`[chrome] close_tabs_when_done`), else they stay for the next
    /// task to reuse. A tab someone else made current, or the user is driving, stays.
    pub(crate) async fn end_task(&self, tag: &str) {
        // Holding the tab, so no switch, reuse or attach lands between choosing a tab and
        // closing it. Busy for long: tried again at the next tick.
        let _busy = match self.exclusive("closing a finished task's tabs").await {
            Ok(g) => g,
            Err(e) => {
                tracing::debug!("end task {tag} later: {e:#}");
                lock(&self.ended).push(tag.to_string());
                return;
            }
        };
        let _ = self.task_ends.send(tag.to_string());
        let close = self.live_config().chrome.close_tabs_when_done;
        let ids: Vec<String> = {
            let mut conn = self.conn.lock().await;
            let Some(c) = conn.as_mut() else { return };
            let Conn {
                tabs, own, current, ..
            } = c;
            let mut ids = Vec::new();
            for (id, t) in tabs.iter_mut() {
                if t.task.as_deref() != Some(tag) {
                    continue;
                }
                t.task = None;
                let elsewhere = current.as_ref() == Some(id)
                    || own.iter().any(|(s, o)| s != tag && o.as_ref() == Some(id));
                if close
                    && !t.keep
                    && t.owner == Some(Owner::Agent)
                    && !elsewhere
                    && !self.activity.is_taken(id)
                {
                    ids.push(id.clone());
                }
            }
            ids
        };
        for id in ids {
            match self.close_tab_held(&id).await {
                Ok(_) => tracing::info!(tab = %id, session = tag, "closed a finished task's tab"),
                Err(e) => tracing::warn!("close tab {id} of a finished task: {e:#}"),
            }
        }
    }

    /// `switch_tab_held`, waiting up to `timeout` for the user to hand the tab over.
    async fn switch_tab_within(&self, id: &str, timeout: Duration) -> Result<Value> {
        let tab = id.parse().ok();
        self.fixable("tab_switch", &[], tab, &[], timeout, move || {
            self.switch_tab_once(id)
        })
        .await
    }

    async fn switch_tab_once(&self, id: &str) -> Result<Value> {
        let mut conn = self.conn.lock().await;
        if let Some(c) = conn.as_mut() {
            self.prune(c);
        }
        if !conn.as_ref().is_some_and(|c| c.tabs.contains_key(id)) {
            let (source, cdp) = self.ensure_link(&mut conn).await?;
            let tabs = self.visible(self.list_tabs(&source, cdp.as_ref()).await?);
            let tab = tabs
                .into_iter()
                .find(|t| t.id == id)
                .ok_or_else(|| anyhow!("no tab {id:?}; see `tabs`"))?;
            // The extension enforces its own policy on attach.
            if matches!(source, Source::Direct(_)) && !self.any_tab(&source) {
                bail!(
                    "tab not allowed: open your own with tab_open, have the user attach it \
                     (`druzhe attach --tab {id}`), or set `[chrome] any_tab = true`"
                );
            }
            let t = self.attach_tab(&source, &cdp, tab, None).await?;
            conn.as_mut()
                .context("not connected")?
                .tabs
                .insert(id.to_string(), t);
        }
        let c = conn.as_mut().context("not connected")?;
        c.make_current(id);
        // Working in the background Druzhe never pulls a tab to the front; CDP drives it unseen.
        if !self.live_config().chrome.background {
            front(c, &self.relay, id).await;
        }
        let t = &c.tabs[id];
        if let Some(p) = &t.page
            && let Err(e) = p.set_overlay(self.host_overlay()).await
        {
            tracing::warn!("overlay: {e}");
        }
        Ok(json!({"tab": t.tab}))
    }

    /// Closes a tab the agent opened. If it was current, no tab is until the next switch,
    /// open or attach.
    pub async fn close_tab(&self, id: &str) -> Result<Value> {
        let _busy = self.exclusive("a tab change").await?;
        self.close_tab_held(id).await
    }

    /// `close_tab` for a caller that already holds the tab (`exclusive`).
    async fn close_tab_held(&self, id: &str) -> Result<Value> {
        let id = match id {
            "" => self
                .current_tab_id()
                .await
                .context("no current tab to close; name the tab")?,
            id => self.tab_named(id).await,
        };
        let id = id.as_str();
        let mut conn = self.conn.lock().await;
        let known_user_tab = conn.as_ref().is_some_and(|c| {
            c.cdp.is_none()
                && c.tabs
                    .get(id)
                    .is_some_and(|t| t.owner != Some(Owner::Agent))
        });
        if known_user_tab {
            bail!("only tabs Druzhe opened can be closed");
        }
        // An agent closes only tabs no other agent's task is using.
        if let (Some(me), Some(c)) = (session(), conn.as_ref())
            && let Some(t) = c.tabs.get(id)
        {
            let theirs = t.task.as_ref().is_some_and(|o| *o != me)
                || c.own
                    .iter()
                    .any(|(s, o)| *s != me && o.as_deref() == Some(id));
            if theirs {
                bail!("tab {id} is in use by another agent's task; close only your own tabs");
            }
        }
        // Connects like any other command: right after a restart nothing is attached yet.
        let (source, cdp) = self.ensure_link(&mut conn).await?;
        let mut ours = conn
            .as_ref()
            .and_then(|c| c.tabs.get(id))
            .and_then(|t| t.owner)
            == Some(Owner::Agent);
        // The extension keeps Druzhe's tabs in its tab group across daemon restarts.
        if !ours && matches!(source, Source::Extension) {
            ours = id
                .parse()
                .is_ok_and(|n| self.relay.agent_tabs().contains(&n))
                || self
                    .list_tabs(&source, cdp.as_ref())
                    .await?
                    .iter()
                    .any(|t| t.id == id && t.owner.as_deref() == Some(Owner::Agent.as_str()));
        }
        match source {
            Source::Direct(_) if ours => bagent_cdp::close_target(cdp.as_ref(), id).await?,
            Source::Extension if ours => self.relay.close_tab(id.parse()?).await?,
            _ => bail!("only tabs Druzhe opened can be closed"),
        }
        let c = conn.as_mut().context("not connected")?;
        c.tabs.remove(id);
        c.drop_gone();
        self.sync_group_label(c);
        Ok(json!({"closed": id, "current": c.current_id()}))
    }

    /// The browser id of the current tab, if any.
    pub async fn current_tab_id(&self) -> Option<String> {
        self.conn.lock().await.as_ref()?.current_id().cloned()
    }

    /// The ref generation of the current tab, if any.
    async fn current_generation(&self) -> Option<u64> {
        self.generation.of(&self.current_tab_id().await?)
    }

    /// Runs a replay's tab change; the replay's `flow_run` holds the tab.
    async fn tab_op(&self, op: TabOp) -> Result<String> {
        match op {
            TabOp::Open(url) => {
                let v = self.open_tab_held(&url, true, None, false).await?;
                v["tab"]["id"]
                    .as_str()
                    .map(str::to_owned)
                    .context("opened a tab with no id")
            }
            TabOp::Switch(id) => self.switch_tab_held(&id).await.map(|_| id),
            TabOp::Close(id) => self.close_tab_held(&id).await.map(|_| id),
        }
    }

    /// Whether the agent may switch to tabs that are neither its own nor handed over.
    fn any_tab(&self, source: &Source) -> bool {
        match source {
            Source::Direct(_) => self.live_config().chrome.any_tab,
            Source::Extension => self.relay.any_tab(),
        }
    }

    /// Drops extension tabs the extension no longer has attached (closed, or the user ended
    /// debugging from the infobar).
    fn prune(&self, c: &mut Conn) {
        if c.source != Some(Source::Extension) {
            return;
        }
        let attached = self.relay.attached_tabs();
        c.tabs
            .retain(|id, _| id.parse().is_ok_and(|n: i64| attached.contains(&n)));
        c.drop_gone();
    }

    async fn tabs(&self) -> Result<Value> {
        let mut conn = self.conn.lock().await;
        if conn.is_none() {
            // Only the link: listing must not need a tab the extension lets us use.
            let source = self.source(&AttachArgs::default()).await?;
            self.link(&mut conn, &source).await?;
        }
        let c = conn.as_mut().ok_or_else(|| anyhow!("not connected"))?;
        self.prune(c);
        let (Some(source), Some(cdp)) = (&c.source, &c.cdp) else {
            bail!("tab listing needs a Chrome connection; run `druzhe attach`");
        };
        let mut tabs = self.visible(self.list_tabs(source, cdp.as_ref()).await?);
        let any = self.any_tab(source);
        for t in &mut tabs {
            let ours = c.tabs.get(&t.id);
            if t.owner.is_none() {
                t.owner = ours.and_then(|o| o.owner).map(|o| o.as_str().into());
            }
            t.name = ours.and_then(|o| o.name.clone());
            t.allowed = match source {
                Source::Direct(_) => t.owner.is_some() || any,
                // The extension decides, and an attached tab is one it allowed.
                Source::Extension => t.allowed || ours.is_some(),
            };
            t.current = c.current_id() == Some(&t.id);
        }
        Ok(json!({"tabs": tabs, "current": c.current_id()}))
    }

    /// The current tab, connecting with the config defaults first if needed.
    /// A tab the user attached from the extension's popup replaces a current tab that is
    /// not the agent's own.
    pub async fn browser(&self) -> Result<Arc<dyn Browser>> {
        self.check_session()?;
        let mut extension = false;
        {
            let mut conn = self.conn.lock().await;
            if let Some(c) = conn.as_mut() {
                let had = c.current_id().is_some();
                self.prune(c);
                if c.tabs.is_empty() && c.source == Some(Source::Extension) {
                    // The extension lost every tab (or relinked): start over. Not in another
                    // tab, though: the one it worked in is gone, and the user's active tab is
                    // not the task's.
                    *conn = None;
                    if had {
                        bail!(
                            "no current tab (it was closed or detached): switch to a tab, open \
                             one, or attach"
                        );
                    }
                } else if !self.adopted_elsewhere(c) {
                    if let Some(t) = c.cur() {
                        return Ok(t.browser.clone());
                    }
                    bail!(
                        "no current tab (it was closed or detached, or your task went quiet and \
                         its tabs closed): switch to a tab, open one, or attach"
                    );
                } else {
                    extension = true;
                }
            }
        }
        let args = AttachArgs {
            extension,
            ..AttachArgs::default()
        };
        // Through the extension, an agent with no tab yet gets its own, in Druzhe's group
        // (behind the user's in background mode), never the user's active tab. A tab the
        // user handed over from the popup is still the one it works in.
        if self.source(&args).await? == Source::Extension && self.relay.adopted().is_none() {
            self.open_tab_once("about:blank", None, false).await?;
        } else {
            self.connect(args).await?;
        }
        let conn = self.conn.lock().await;
        conn.as_ref()
            .and_then(|c| c.cur())
            .map(|t| t.browser.clone())
            .ok_or_else(|| anyhow!("not connected"))
    }

    /// True when `c` is an extension connection whose current tab is not the agent's own,
    /// and the user attached another tab from the popup since.
    fn adopted_elsewhere(&self, c: &Conn) -> bool {
        let Some(adopted) = self.relay.adopted().map(|id| id.to_string()) else {
            return false;
        };
        c.source == Some(Source::Extension)
            && !c.tabs.contains_key(&adopted)
            && c.cur().and_then(|t| t.owner) != Some(Owner::Agent)
    }

    pub fn host_overlay(&self) -> bool {
        self.host_overlay.load(Ordering::SeqCst)
    }

    /// Turns the activity overlay on or off for host-driven actions, on the attached tabs now
    /// and on every tab attached later.
    pub async fn set_host_overlay(&self, on: bool) {
        self.host_overlay.store(on, Ordering::SeqCst);
        let pages: Vec<_> = match self.conn.lock().await.as_ref() {
            Some(c) => c.tabs.values().filter_map(|t| t.page.clone()).collect(),
            None => vec![],
        };
        for p in pages {
            if let Err(e) = p.set_overlay(on).await {
                tracing::warn!("overlay: {e}");
            }
        }
    }

    /// The screencast of the attached tab (created on first use).
    pub fn live(&self) -> Arc<Live> {
        self.live.clone()
    }

    /// The current tab as a Chrome page, when it is one (not a test fake).
    pub async fn page(&self) -> Option<Arc<CdpBrowser>> {
        self.conn.lock().await.as_ref()?.cur()?.page.clone()
    }

    pub fn confirm(&self) -> Arc<dyn Confirm> {
        self.confirm.clone()
    }

    /// Tells the guard which port the dashboard serves on, so the agent never reaches it.
    pub fn set_ui_port(&self, port: u16) {
        *lock(&self.fence.ui_port) = Some(port);
    }

    /// True when `url` is one of our own services, which no client may attach to.
    pub fn fences(&self, url: &str) -> bool {
        self.fence.blocks(url)
    }

    /// `tabs` without our own dashboard pages.
    fn visible(&self, tabs: Vec<Tab>) -> Vec<Tab> {
        tabs.into_iter()
            .filter(|t| !self.fence.blocks(&t.url))
            .collect()
    }

    /// The config as last saved: tiers, providers and the guard's allowlist apply to the
    /// next run or action.
    pub fn live_config(&self) -> Config {
        self.live_config
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Hold while reading, changing and saving config.toml or profile.toml.
    pub fn config_write(&self) -> std::sync::MutexGuard<'_, ()> {
        lock(&self.config_write)
    }

    /// The approval policy a guard reads at every action, from the live config: approvals
    /// mode, trusted sites and, for `agent`, its access. A trusted-sites list that no longer
    /// parses trusts nothing.
    pub fn live_policy(
        &self,
        agent: Option<&'static str>,
    ) -> Arc<dyn Fn() -> Policy + Send + Sync> {
        let config = self.live_config.clone();
        Arc::new(move || {
            let c = config.read().unwrap_or_else(PoisonError::into_inner);
            let mut p = Policy {
                approvals_off: c.approvals.mode == crate::config::ApprovalMode::Off,
                trusted: TrustedSites::new(&c.approvals.trusted_sites).unwrap_or_default(),
                ..Policy::default()
            };
            match agent.map(|a| (a, c.access(a))) {
                Some((a, crate::config::Access::Read)) => {
                    p.read_only = Some(format!(
                        "read only: {} may look, read and navigate but not act on a page \
                         (Druzhe's Settings, Agents)",
                        crate::config::agent_label(a)
                    ));
                }
                Some((a, crate::config::Access::Off)) => {
                    p.refuse_all = Some(format!(
                        "{} is off in Druzhe's Settings (Agents); turn it back on there",
                        crate::config::agent_label(a)
                    ));
                }
                _ => {}
            }
            p
        })
    }

    /// Applies a config the dashboard saved, without a restart.
    pub fn reload_config(&self, config: Config) {
        if let Some(hub) = &self.hub {
            hub.set_native_dialog(config.approvals.native_dialog);
        }
        // Attached pages see it at their next upload or action, also mid-run.
        self.quiet.store(config.chrome.background, Ordering::SeqCst);
        *self
            .upload_dirs
            .write()
            .unwrap_or_else(PoisonError::into_inner) = config.guard.upload_dirs();
        *self
            .live_config
            .write()
            .unwrap_or_else(PoisonError::into_inner) = config;
        // The extension (badge, banner, "Any tab") and the dashboard's banner follow changes
        // made anywhere.
        self.push_settings();
        self.activity
            .settings(json!({"approvals_mode": self.live_config().approvals.mode}));
    }

    /// The guard rules every client shares. `allow` overrides the config allowlist when
    /// non-empty.
    pub fn guard(&self, allow: &[String]) -> Result<Guard> {
        // A bad list fails here, closed; the live policy then trusts nothing.
        TrustedSites::new(&self.live_config().approvals.trusted_sites)?;
        Ok(Guard::new(self.confirm.clone())
            .allowlist(self.allowlist(allow)?)
            .live_policy(self.live_policy(None))
            .vault(self.vault())
            .grants(self.grants.clone())
            .effects(self.learned.clone())
            .audit(self.audit.clone())
            .off_limits(self.fence.ports())
            .upload_dirs(self.live_config().guard.upload_dirs()))
    }

    /// `allow` when non-empty, else the live config's allowlist.
    pub fn allowlist(&self, allow: &[String]) -> Result<OriginAllowlist> {
        let config = self
            .live_config
            .read()
            .unwrap_or_else(PoisonError::into_inner);
        let patterns = if allow.is_empty() {
            &config.guard.allowlist[..]
        } else {
            allow
        };
        Ok(OriginAllowlist::new(patterns)?)
    }

    /// A guarded browser for one task.
    pub async fn guarded(&self, task: String, allow: &[String]) -> Result<Guarded> {
        Ok(self.guard(allow)?.wrap(self.browser().await?, task))
    }

    /// A snapshot of the attached tab, kept for diffs and recording. A dropped connection is
    /// reset so the next call reconnects.
    pub async fn take_snapshot(&self, opts: &SnapshotOpts) -> Result<Snapshot> {
        Ok(self.snapshot_gen(opts).await?.0)
    }

    /// `take_snapshot` and the ref generation its refs belong to (`Act.generation`).
    /// Notes how long a host tool that runs no action took. Best effort: a failed write only
    /// leaves the step untimed.
    pub fn record_timing(&self, t: ToolTiming) {
        if let Err(e) = self.audit.record_timing(&t) {
            tracing::warn!("timing line not written: {e}");
        }
    }

    pub async fn snapshot_gen(&self, opts: &SnapshotOpts) -> Result<(Snapshot, u64)> {
        let _busy = self.exclusive("another client's snapshot").await?;
        let res = async {
            Ok(self
                .guarded("snapshot".into(), &[])
                .await?
                .snapshot(opts)
                .await?)
        }
        .await;
        let s = self.reset_on_disconnect(res).await?;
        Ok((s, self.current_generation().await.unwrap_or_default()))
    }

    /// The page URL and its visible text (or of `target`), not yet fenced.
    pub async fn read_raw(&self, target: Option<&Target>) -> Result<(String, String)> {
        let res = async {
            let b = self.guarded("read".into(), &[]).await?;
            Ok((b.url().await?, b.read_text(target).await?))
        }
        .await;
        self.reset_on_disconnect(res).await
    }

    async fn reset_on_disconnect<T>(&self, res: Result<T>) -> Result<T> {
        if let Err(e) = &res
            && is_disconnect(e)
        {
            *self.conn.lock().await = None;
        }
        res
    }

    async fn snapshot(&self, opts: &SnapshotOpts) -> Result<Value> {
        let (s, generation) = self.snapshot_gen(opts).await?;
        let mut v = json!({
            "generation": generation,
            "url": s.url,
            "title": s.title,
            "refs": s.refs.len(),
            "text": wrap_untrusted(&s.url, &s.text),
        });
        if let Some(kind) = detect_captcha(&s) {
            v["captcha"] = json!(format!("{kind:?}"));
            v["hint"] = json!(CAPTCHA_HINT);
        }
        Ok(v)
    }

    async fn read(&self, target: Option<&Target>) -> Result<Value> {
        let (url, text) = self.read_raw(target).await?;
        Ok(json!({"url": url, "text": wrap_untrusted(&url, &text)}))
    }

    /// The open handover and its events, for the dashboard.
    pub fn attention(&self) -> Arc<Attention> {
        self.attention.clone()
    }

    /// Hands the current tab to the user (a CAPTCHA, or the human check `reason` names) and
    /// waits up to `timeout` until they solve it; false when they did not. Other clients'
    /// actions wait meanwhile.
    pub async fn handover(
        &self,
        reason: Option<&str>,
        timeout: Duration,
        task_id: &str,
    ) -> Result<bool> {
        let _busy = self.exclusive("the user solving a check").await?;
        let page = self.browser().await?;
        let snap = page.snapshot(&SnapshotOpts::default()).await;
        let captcha = matches!(&snap, Ok(s) if detect_captcha(s).is_some());
        let tab_id = front_current(&self.conn, &self.relay, &self.quiet).await;
        // The cursor breathes in the tab while the user is on it.
        let overlay = self.page().await;
        if let Some(p) = &overlay {
            p.overlay_waiting(Some(
                "Waiting for you: solve the check, then Druzhe continues",
            ))
            .await;
        }
        let solved = self
            .attention
            .wait(page.as_ref(), tab_id, captcha, reason, task_id, timeout)
            .await;
        if let Some(p) = &overlay {
            p.overlay_waiting(None).await;
        }
        Ok(solved)
    }

    /// How long an action waits for the user to fix a notice.
    fn notice_timeout(&self) -> Duration {
        *lock(&self.notice_timeout)
    }

    /// Runs `op`; when it fails on a block only the user can fix (see `Notice`) and the
    /// extension is linked to say so, shows the notice, waits up to `timeout` for the fix and
    /// runs `op` once more. `tab` is the tab `op` is about (a switch), else the current one;
    /// `uploads` the paths of an upload `op` makes, as the agent sent them.
    /// Not fixed in time, or declined: the error says what the user was shown.
    async fn fixable<T, F: Future<Output = Result<T>>>(
        &self,
        task_id: &str,
        allow: &[String],
        tab: Option<i64>,
        uploads: &[String],
        timeout: Duration,
        op: impl Fn() -> F,
    ) -> Result<T> {
        let e = match op().await {
            Err(e) => e,
            ok => return ok,
        };
        let Some((notice, site, pattern)) = self.blocker(&e, allow, tab, uploads).await else {
            return Err(e);
        };
        let began = Instant::now();
        let tab_id = tab.or_else(|| ext_tab(&self.conn));
        let stop = self.stoppable_act();
        let relay = self.relay.clone();
        let fixed = move || match notice {
            Notice::FileAccess => relay.file_access() == Some(true),
            Notice::TabAccess => {
                relay.any_tab() || tab.is_some_and(|t| relay.user_tabs().contains(&t))
            }
            // Only the user's button ends these.
            Notice::RestrictedPage | Notice::Allowlist | Notice::UploadFolder => false,
        };
        let (fix, item) = self
            .attention
            .notice(
                notice,
                &site,
                pattern,
                tab_id,
                task_id,
                timeout,
                &stop.cancel,
                fixed,
            )
            .await;
        match fix {
            Fix::Stopped => bail!(activity::STOPPED),
            Fix::TimedOut => Err(e.context(format!(
                "the user was shown \"{}\" in the Druzhe extension and hasn't fixed it yet",
                item.message
            ))),
            Fix::Declined => Err(e.context(format!(
                "the user declined \"{}\" in the Druzhe extension (\"Not now\"); don't retry \
                 this step",
                item.message
            ))),
            Fix::Fixed if notice == Notice::RestrictedPage => bail!(DONE_BY_HAND),
            Fix::Fixed => {
                if notice == Notice::FileAccess {
                    // A nested notice (the tab handed over again) gets only the time left.
                    let left = timeout.saturating_sub(began.elapsed());
                    self.relink(tab_id, left).await.with_context(|| {
                        format!(
                            "the user fixed \"{}\", but Druzhe could not get back to the tab",
                            item.message
                        )
                    })?;
                }
                op().await
            }
        }
    }

    /// The notice for `e`, its site and, for the allowlist (or an upload folder), the pattern
    /// (folder) its fix adds; none when the agent can recover by itself or no extension is
    /// linked to show it. Only the typed error decides, never text further up the chain (page
    /// or agent text).
    async fn blocker(
        &self,
        e: &anyhow::Error,
        allow: &[String],
        tab: Option<i64>,
        uploads: &[String],
    ) -> Option<(Notice, String, Option<String>)> {
        use bagent_core::Error as E;
        if !self.relay.is_connected() {
            return None;
        }
        let err = e.downcast_ref::<E>()?;
        // The guard's origin block.
        if let E::Denied(m) = err
            && let Some(url) = m.strip_prefix(ORIGIN_BLOCKED)
        {
            // A request's own `allow` is not the user's allowlist; an empty one blocks only
            // non-web URLs, which no allowlist entry fixes.
            if !allow.is_empty() || !self.allowlist(&[]).is_ok_and(|a| a.is_restricted()) {
                return None;
            }
            let u = reqwest::Url::parse(url).ok()?;
            if !matches!(u.scheme(), "http" | "https") {
                return None;
            }
            let host = u.host_str()?.to_string();
            let pattern = match u.port() {
                Some(port) => format!("{}://{host}:{port}", u.scheme()),
                None => host.clone(),
            };
            return Some((Notice::Allowlist, host, Some(pattern)));
        }
        // The guard's upload folder check. The folder comes from the agent's request, never
        // from the page; a vault placeholder is not shown.
        if let E::Refused(m) = err
            && m.starts_with(UPLOAD_REFUSED)
        {
            let dirs = self.live_config().guard.upload_dirs();
            let folder = uploads
                .iter()
                .filter(|p| !p.contains("{{"))
                .filter(|p| matches!(upload_file(p, &dirs), Err(E::Refused(_))))
                .find_map(|p| Some(Path::new(p).canonicalize().ok()?.parent()?.to_path_buf()))?;
            let home = crate::config::home();
            // The root or the home folder is never offered: only "Not now".
            let own = self.paths.own_dirs();
            return Some(
                match crate::config::upload_dir(&folder, home.as_deref(), &own) {
                    Ok(dir) => (
                        Notice::UploadFolder,
                        crate::handover::folder_label(&dir, home.as_deref()),
                        Some(dir.to_string_lossy().into_owned()),
                    ),
                    Err(_) => (Notice::UploadFolder, String::new(), None),
                },
            );
        }
        let on_extension = self
            .conn
            .lock()
            .await
            .as_ref()
            .is_some_and(|c| c.source == Some(Source::Extension));
        if !on_extension {
            return None;
        }
        // The extension's own refusals are `Extension` errors, which only the relay makes.
        let notice = match err {
            E::Refused(m) if m.starts_with(FILES_NOT_ATTACHED) => {
                (self.relay.file_access() == Some(false)).then_some(Notice::FileAccess)?
            }
            E::Extension(m) if m.starts_with(EXT_NOT_ALLOWED) && tab.is_some() => Notice::TabAccess,
            E::Extension(m) if restricted(m) => Notice::RestrictedPage,
            E::Cdp { message, .. } if restricted(message) => Notice::RestrictedPage,
            _ => return None,
        };
        Some((notice, self.tab_site(tab).await, None))
    }

    /// The host of extension tab `tab`, else of the current tab; empty when unknown.
    async fn tab_site(&self, tab: Option<i64>) -> String {
        let url = match tab {
            Some(id) => self
                .relay
                .list_tabs()
                .await
                .ok()
                .and_then(|tabs| tabs.into_iter().find(|t| t.id == id))
                .map(|t| t.url),
            None => {
                let page = self
                    .conn
                    .lock()
                    .await
                    .as_ref()
                    .and_then(|c| c.cur())
                    .map(|t| t.browser.clone());
                match page {
                    Some(p) => p.url().await.ok(),
                    None => None,
                }
            }
        };
        url.map(|u| crate::handover::site(&u)).unwrap_or_default()
    }

    /// Turning file access on reloads the extension, which drops its link and debugger
    /// sessions: waits for the link, then switches back to `tab` if it was lost, with
    /// `timeout` for a notice on the way.
    async fn relink(&self, tab: Option<i64>, timeout: Duration) -> Result<()> {
        self.relay.wait_connected(EXTENSION_GRACE).await;
        let Some(tab) = tab.map(|t| t.to_string()) else {
            return Ok(());
        };
        let lost = {
            let mut conn = self.conn.lock().await;
            if let Some(c) = conn.as_mut() {
                self.prune(c);
            }
            !conn.as_ref().is_some_and(|c| c.current_id() == Some(&tab))
        };
        if lost {
            Box::pin(self.switch_tab_within(&tab, timeout)).await?;
        }
        Ok(())
    }

    /// The user pressed a notice's fix button (the extension's `attention_fix`, or the
    /// dashboard): "Allow this site" adds the blocked origin to the allowlist first. Only the
    /// user's channels call this; the agent has no way to.
    pub fn fix_attention(&self, id: u64) -> Result<()> {
        let item = self.open_notice(id)?;
        match item.kind.as_str() {
            "allowlist" => self.allow_site(item.allow.as_deref().context("no site to allow")?)?,
            "upload_folder" => self.allow_upload_dir(
                item.allow
                    .as_deref()
                    .context("no folder to allow: the file is in your home folder or the root")?,
            )?,
            "restricted_page" => {}
            other => bail!("a {other} notice is fixed in Chrome, not with a button"),
        }
        self.attention.fix(id);
        Ok(())
    }

    /// The user pressed "Not now" on a notice (the extension's `attention_decline`, or the
    /// dashboard): the action waiting on it fails as declined.
    pub fn decline_attention(&self, id: u64) -> Result<()> {
        self.open_notice(id)?;
        self.attention.decline(id);
        Ok(())
    }

    /// Open notice `id`; a human check (a CAPTCHA) is not one.
    fn open_notice(&self, id: u64) -> Result<crate::handover::Item> {
        self.attention
            .get(id)
            .filter(|i| i.kind != "captcha" && i.kind != "check")
            .ok_or_else(|| anyhow!("no open notice {id}"))
    }

    /// Adds `pattern` to `guard.allowlist` in config.toml (saved like the dashboard's
    /// settings), applies it, and writes an audit line.
    fn allow_site(&self, pattern: &str) -> Result<()> {
        let _w = self.config_write();
        let path = self.paths.config_file();
        let mut c = if path.exists() {
            Config::load(&path)?
        } else {
            self.live_config()
        };
        if !c.guard.allowlist.iter().any(|p| p == pattern) {
            c.guard.allowlist.push(pattern.to_string());
        }
        crate::ui::settings::save(&path, &c)?;
        self.reload_config(c);
        self.record_timing(ToolTiming {
            ts_ms: crate::now_ms(),
            task_id: format!("user:{pattern}"),
            tool: "allowlist_add".into(),
            duration_ms: 0,
            error: None,
        });
        tracing::info!(pattern, "the user allowed a site");
        Ok(())
    }

    /// Adds `dir` to `guard.upload_dirs` in config.toml (saved like the dashboard's settings),
    /// applies it, and writes an audit line. `dir` is the canonical folder the notice offered:
    /// refused unless it still resolves to itself (not swapped for a link since), and refused
    /// for the root, the home folder, hidden folders and Druzhe's own.
    fn allow_upload_dir(&self, dir: &str) -> Result<()> {
        let offered = Path::new(dir);
        let own = self.paths.own_dirs();
        let dir = crate::config::upload_dir(offered, crate::config::home().as_deref(), &own)?;
        if dir != offered {
            bail!(
                "{} changed since you were asked (it now leads elsewhere); nothing was added",
                offered.display()
            );
        }
        let _w = self.config_write();
        let path = self.paths.config_file();
        let mut c = if path.exists() {
            Config::load(&path)?
        } else {
            self.live_config()
        };
        let have = c.guard.upload_dirs();
        if !have
            .iter()
            .any(|d| d.canonicalize().is_ok_and(|d| d == dir))
        {
            c.guard.upload_dirs.push(dir.clone());
        }
        crate::ui::settings::save(&path, &c)?;
        self.reload_config(c);
        self.record_timing(ToolTiming {
            ts_ms: crate::now_ms(),
            task_id: format!("user:{}", dir.display()),
            tool: "upload_dir_add".into(),
            duration_ms: 0,
            error: None,
        });
        tracing::info!(dir = %dir.display(), "the user allowed an upload folder");
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn set_notice_timeout(&self, t: Duration) {
        *lock(&self.notice_timeout) = t;
    }

    /// `handover` for a standalone run's guard, which already holds the tab.
    pub fn handover_hook(&self) -> Arc<dyn Handover> {
        Arc::new(GuardHandover {
            conn: self.conn.clone(),
            relay: self.relay.clone(),
            attention: self.attention.clone(),
            quiet: self.quiet.clone(),
        })
    }

    pub(crate) async fn flow(&self, name: &str) -> Result<Flow> {
        if let Some(f) = self.store.by_name(name).await? {
            return Ok(f);
        }
        self.store
            .get(name)
            .await?
            .ok_or_else(|| anyhow!("no flow named {name:?}; see `druzhe flow list`"))
    }

    async fn flow_list(&self) -> Result<Value> {
        let flows = self.store.list().await?;
        let rows: Vec<Value> = flows
            .iter()
            .map(|f| {
                json!({
                    "id": f.id, "name": f.name, "version": f.version, "steps": f.steps.len(),
                    "vars": f.vars, "url_patterns": f.url_patterns, "updated_at": f.updated_at,
                })
            })
            .collect();
        Ok(json!({"flows": rows}))
    }

    pub fn activity(&self) -> Arc<Activity> {
        self.activity.clone()
    }

    /// The user takes extension tab `tab_id` over (`on`) or hands it back: its actions are
    /// refused meanwhile, and its dock says so.
    pub async fn takeover(&self, tab_id: i64, on: bool) {
        let tab = tab_id.to_string();
        self.activity.takeover(&tab, on);
        let page = {
            let conn = self.conn.lock().await;
            conn.as_ref()
                .and_then(|c| c.tabs.get(&tab))
                .and_then(|t| t.page.clone())
        };
        if let Some(p) = page {
            p.overlay_waiting(on.then_some("You're driving; Druzhe is paused"))
                .await;
        }
    }

    /// `flows.toml`: flow schedules, next to the flow database.
    pub fn schedules_file(&self) -> PathBuf {
        self.paths.flows_db().with_file_name("flows.toml")
    }

    /// Starts the daemon's background work: host task recaps, the user's Stop and Take over
    /// from the extension, and flow schedules.
    pub fn start_workers(self: &Arc<Self>) -> Vec<tokio::task::JoinHandle<()>> {
        // Stop, from the side panel or a page's dock: the docks of the stopped task's tabs (all
        // for a Stop of every task) say Druzhe stopped.
        let mut events = self.activity.subscribe();
        let weak = Arc::downgrade(self);
        let docks = tokio::spawn(async move {
            loop {
                let tabs = match events.recv().await {
                    Ok(("stopped", tabs)) => tabs,
                    Ok(_) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(_) => return,
                };
                let shows = |id: &String| {
                    tabs.as_array()
                        .is_none_or(|t| t.iter().any(|x| x.as_str() == Some(id)))
                };
                let Some(svc) = weak.upgrade() else { return };
                let pages: Vec<_> = match svc.conn.lock().await.as_ref() {
                    Some(c) => c
                        .tabs
                        .iter()
                        .filter(|(id, _)| shows(id))
                        .filter_map(|(_, t)| t.page.clone())
                        .collect(),
                    None => vec![],
                };
                for p in pages {
                    tokio::spawn(async move { p.overlay_stopped().await });
                }
            }
        });
        let mut controls = self.relay.controls();
        let svc = Arc::downgrade(self);
        let user = tokio::spawn(async move {
            loop {
                let m = match controls.recv().await {
                    Ok(m) => m,
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(_) => return,
                };
                let Some(svc) = svc.upgrade() else { return };
                match m {
                    bagent_core::relay::RelayMsg::Takeover { tab_id, on } => {
                        svc.takeover(tab_id, on).await;
                    }
                    bagent_core::relay::RelayMsg::Stop { task_id } => {
                        svc.activity.stop(task_id.as_deref());
                    }
                    bagent_core::relay::RelayMsg::AttentionFix { id } => {
                        if let Err(e) = svc.fix_attention(id) {
                            tracing::warn!("notice fix: {e:#}");
                        }
                    }
                    bagent_core::relay::RelayMsg::AttentionDecline { id } => {
                        if let Err(e) = svc.decline_attention(id) {
                            tracing::warn!("notice decline: {e:#}");
                        }
                    }
                    bagent_core::relay::RelayMsg::Policy { any_tab } => {
                        if let Err(e) = svc.put_permissions(json!({"any_tab": any_tab})) {
                            tracing::warn!("any tab: {e:#}");
                        }
                    }
                    bagent_core::relay::RelayMsg::DashboardOpen => svc.open_dashboard().await,
                    bagent_core::relay::RelayMsg::UpdateRun => {
                        let svc = svc.clone();
                        tokio::spawn(async move {
                            if let Err(e) = svc.run_update().await {
                                svc.update_failed(format!("{e:#}"));
                            }
                        });
                    }
                    _ => {}
                }
            }
        });
        let activity = self.activity.clone();
        let quiet = tokio::spawn(async move {
            let mut tick = tokio::time::interval(Duration::from_secs(1));
            loop {
                tick.tick().await;
                activity.tick();
            }
        });
        let svc = Arc::downgrade(self);
        let schedules = tokio::spawn(async move {
            let mut due = bagent_flow::Due::default();
            let mut tick = tokio::time::interval(SCHEDULE_TICK);
            loop {
                tick.tick().await;
                let Some(svc) = svc.upgrade() else { return };
                for name in svc.due_flows(&mut due) {
                    let svc = svc.clone();
                    tokio::spawn(async move { svc.run_scheduled(&name).await });
                }
            }
        });
        // New releases: at start, then hourly (the check itself asks GitHub at most daily).
        let svc = Arc::downgrade(self);
        let updates = tokio::spawn(async move {
            let mut tick = tokio::time::interval(UPDATE_TICK);
            loop {
                tick.tick().await;
                let Some(svc) = svc.upgrade() else { return };
                if let Err(e) = svc.check_updates(false).await {
                    tracing::debug!("update check: {e:#}");
                }
                svc.auto_update().await;
            }
        });
        // Tasks that ended close their tabs.
        let svc = Arc::downgrade(self);
        let tasks = tokio::spawn(async move {
            let mut tick = tokio::time::interval(Duration::from_secs(1));
            loop {
                tick.tick().await;
                let Some(svc) = svc.upgrade() else { return };
                let idle = svc.live_config().daemon.task_idle();
                for tag in svc.ended_tasks(idle) {
                    svc.end_task(&tag).await;
                }
            }
        });
        vec![user, docks, quiet, schedules, updates, tasks]
    }

    /// Flows due now by `flows.toml`; a bad file is logged and runs nothing.
    fn due_flows(&self, due: &mut bagent_flow::Due) -> Vec<String> {
        match bagent_flow::schedule::load(&self.schedules_file()) {
            Ok(all) => due.check(&all, local_now()),
            Err(e) => {
                tracing::warn!("flow schedules: {e}");
                Vec::new()
            }
        }
    }

    /// True when a flow is scheduled, so the daemon stays up for it.
    pub fn has_schedules(&self) -> bool {
        bagent_flow::schedule::load(&self.schedules_file()).is_ok_and(|s| !s.is_empty())
    }

    /// Replays scheduled flow `name` with its saved variable defaults, like the dashboard's
    /// Run. A step that needs approval waits for it as always; nothing is auto-approved.
    async fn run_scheduled(&self, name: &str) {
        let vars = match self.flow(name).await {
            Ok(f) => std::fs::read(self.paths.flow_vars())
                .ok()
                .and_then(|b| {
                    serde_json::from_slice::<HashMap<String, HashMap<String, String>>>(&b).ok()
                })
                .and_then(|mut all| all.remove(&f.id))
                .unwrap_or_default(),
            Err(e) => {
                tracing::warn!("scheduled flow {name:?}: {e:#}");
                return;
            }
        };
        tracing::info!("scheduled flow {name:?} starts");
        match self.flow_run(SCHEDULED, name, vars, &[]).await {
            Ok(v) => tracing::info!("scheduled flow {name:?}: {}", v["outcome"]),
            Err(e) => tracing::warn!("scheduled flow {name:?}: {e:#}"),
        }
    }

    /// Stops run `run_id` (a replay or `druzhe run`) before its next step; false if no such
    /// run is in flight.
    pub fn cancel_run(&self, run_id: &str) -> bool {
        lock(&self.runs)
            .get(run_id)
            .inspect(|c| c.store(true, Ordering::SeqCst))
            .is_some()
    }

    /// Registers a run under the request id (the dashboard passes its own run id), or a
    /// fresh one when that is empty or already running. `end_run` unregisters it.
    pub fn start_run(&self, request_id: &str) -> (String, Arc<AtomicBool>) {
        let mut runs = lock(&self.runs);
        // The id names the run's recording, so it must be file-safe too.
        let usable = !request_id.is_empty()
            && request_id.len() <= 64
            && request_id
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'));
        let id = if !usable || runs.contains_key(request_id) {
            format!("run-{}", self.next_run.fetch_add(1, Ordering::SeqCst))
        } else {
            request_id.to_string()
        };
        let cancel = Arc::new(AtomicBool::new(false));
        runs.insert(id.clone(), cancel.clone());
        // A run the user started (not the host after a Stop) runs.
        if !request_id.starts_with(HOST_ID_PREFIX) {
            self.activity.resume(request_id);
        }
        (id, cancel)
    }

    pub fn end_run(&self, run_id: &str) {
        lock(&self.runs).remove(run_id);
    }

    /// A host act's cancel flag, in `runs` (for Stop) until the act ends or is dropped.
    fn stoppable_act(&self) -> StoppableAct {
        let id = format!("act-{}", self.next_run.fetch_add(1, Ordering::SeqCst));
        let cancel = Arc::new(AtomicBool::new(false));
        lock(&self.runs).insert(id.clone(), cancel.clone());
        StoppableAct {
            runs: self.runs.clone(),
            id,
            cancel,
        }
    }

    /// Replays with zero LLM calls. A failed step is healed with a model when tiers are
    /// configured (`druzhe flow run`, the dashboard), else returned to the caller to heal.
    /// The MCP host (request ids from [`HOST_ID_PREFIX`]) always heals itself: it is the
    /// brain there, and the daemon never spends the user's API keys on its behalf.
    async fn flow_run(
        &self,
        request_id: &str,
        name: &str,
        vars: HashMap<String, String>,
        allow: &[String],
    ) -> Result<Value> {
        // Replayer classifies each step against the live snapshot, so imported or hand-edited
        // flows that lack the irreversible flag still confirm before a submit.
        let flow = self.flow(name).await?;
        // A schedule runs unattended: it never spends the user's API keys either.
        let heal: Arc<dyn HealHook> = if request_id.starts_with(HOST_ID_PREFIX)
            || request_id == SCHEDULED
        {
            Arc::new(NoHeal)
        } else {
            match crate::run::heal_router(&self.live_config()) {
                Ok(router) => {
                    let mut task = Task::new(&flow.name, &flow.name).flow(&flow.name);
                    task.params = vars.clone().into_iter().collect();
                    Arc::new(Agent::new(router, self.guard(allow)?, self.store()).heal_hook(&task))
                }
                Err(e) => {
                    tracing::debug!("flow run heals in the caller: {e:#}");
                    Arc::new(NoHeal)
                }
            }
        };
        let (run_id, cancel) = self.start_run(request_id);
        let res = async {
            let _busy = self.exclusive(&format!("flow {:?}", flow.name)).await?;
            self.browser().await?;
            let (ops, mut asks) = mpsc::unbounded_channel();
            let tabs = ServiceTabs {
                conn: self.conn.clone(),
                session: session(),
                ops,
            };
            let tabs = TabsBrowser::new(tabs, self.current_tab_id().await);
            let g = self
                .guard(allow)?
                .run(run_id.clone(), cancel)
                .wrap(Arc::new(tabs), format!("flow:{}", flow.name));
            let g = Arc::new(g);
            let mut run = std::pin::pin!(replay(
                g.clone(),
                heal,
                self.store.clone(),
                flow.clone(),
                vars
            ));
            let r = loop {
                tokio::select! {
                    r = &mut run => break r,
                    Some((op, reply)) = asks.recv() => {
                        // The replay waits for the answer; it may have stopped meanwhile.
                        let _ = reply.send(self.tab_op(op).await);
                    }
                }
            };
            Ok::<_, anyhow::Error>((g, r))
        }
        .await;
        self.end_run(&run_id);
        self.activity
            .finish(&format!("flow:{}", flow.name), Some(&flow.name));
        let (g, res) = res?;
        let report = match res {
            Err(_) if g.cancelled() => {
                return Ok(
                    json!({"flow": flow.name, "daemon_run_id": run_id, "outcome": "cancelled"}),
                );
            }
            // Nobody answered an approval: not a deny. The guard audited it.
            Err(e)
                if matches!(e.downcast_ref(), Some(bagent_flow::ReplayError::Browser(b))
                    if b.code() == Some(bagent_core::Code::ApprovalTimeout)) =>
            {
                return Ok(json!({"flow": flow.name, "daemon_run_id": run_id,
                    "outcome": "unanswered", "reason": e.to_string()}));
            }
            r => r?,
        };
        let run = &report.run;
        let mut v = json!({
            "flow": flow.name,
            "version": report.flow.version,
            "daemon_run_id": run_id,
            "run_id": run.id,
            "ok": run.ok,
            "llm_calls": run.llm_calls,
            "error": run.error,
        });
        match report.outcome {
            Outcome::Done => v["outcome"] = json!("done"),
            // The guard audited the deny.
            Outcome::Denied { step_index } => {
                v["outcome"] = json!("denied");
                v["step_index"] = json!(step_index);
            }
            Outcome::NeedsHeal(req) => {
                v["outcome"] = json!("needs_heal");
                v["step_index"] = json!(req.step_index);
                v["step"] = serde_json::to_value(&req.step)?;
                v["failed"] = serde_json::to_value(&req.failed)?;
                v["reason"] = json!(req.reason);
                v["snapshot"] = json!(wrap_untrusted(&req.snapshot.url, &req.snapshot.text));
            }
        }
        if g.cancelled() && v["outcome"] != "done" {
            v["outcome"] = json!("cancelled");
        }
        Ok(v)
    }
}

/// The extension tab id of the current tab, if it is one and the connection is not busy (a
/// step is shown without its tab rather than wait).
fn ext_tab(conn: &tokio::sync::Mutex<Option<Conn>>) -> Option<i64> {
    let conn = conn.try_lock().ok()?;
    let c = conn.as_ref()?;
    (c.source == Some(Source::Extension))
        .then(|| c.current_id()?.parse().ok())
        .flatten()
}

/// The request id of scheduled flow runs.
const SCHEDULED: &str = "schedule";

/// How often flow schedules are checked.
const SCHEDULE_TICK: Duration = Duration::from_secs(20);

/// Whether a flow in `file` has a slot starting between `SCHEDULE_BEHIND_SECS` before and
/// `SCHEDULE_AHEAD_SECS` after `local`.
fn schedule_soon_at(file: &Path, local: i64) -> bool {
    bagent_flow::schedule::load(file).is_ok_and(|all| {
        all.values()
            .any(|s| s.slot(local - SCHEDULE_BEHIND_SECS) != s.slot(local + SCHEDULE_AHEAD_SECS))
    })
}

/// Unix seconds now, shifted to local time (schedules are local).
fn local_now() -> i64 {
    let now = std::time::SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64);
    let t = now as libc::time_t;
    // SAFETY: localtime_r only writes the `tm` it is given.
    let offset = unsafe {
        let mut tm: libc::tm = std::mem::zeroed();
        if libc::localtime_r(&t, &mut tm).is_null() {
            0
        } else {
            tm.tm_gmtoff as i64
        }
    };
    now + offset
}

/// Confirmation fallbacks after the dashboard or MCP: the OS dialog, then the terminal, but
/// only when this process has one (a detached daemon or a host's stdio server does not).
/// What a snapshot showing a captcha tells the host.
pub const CAPTCHA_HINT: &str = "captcha detected: call wait_for_user, the user is being notified";

/// Brings tab `id` of `c` to the front; best effort.
async fn front(c: &Conn, relay: &ExtRelay, id: &str) {
    let res = match (&c.source, &c.cdp) {
        (Some(Source::Direct(_)), Some(cdp)) => bagent_cdp::activate_target(cdp.as_ref(), id).await,
        (Some(Source::Extension), _) => id
            .parse()
            .map_err(|_| bagent_core::Error::Other(format!("bad tab id {id}")))
            .and_then(|n| relay.activate_tab(n)),
        _ => Ok(()),
    };
    if let Err(e) = res {
        tracing::warn!("activate tab {id}: {e}");
    }
}

/// Brings the current tab to the front, unless Druzhe works in the background (`quiet`): then
/// the user's tab stays where it is and the notification takes them there. Its extension tab
/// id, if it has one.
async fn front_current(
    conn: &tokio::sync::Mutex<Option<Conn>>,
    relay: &ExtRelay,
    quiet: &AtomicBool,
) -> Option<i64> {
    let conn = conn.lock().await;
    let c = conn.as_ref()?;
    let id = c.current_id()?.clone();
    if !quiet.load(Ordering::SeqCst) {
        front(c, relay, &id).await;
    }
    (c.source == Some(Source::Extension))
        .then(|| id.parse().ok())
        .flatten()
}

/// `Service::handover` without the tab lock, which the run holding the guard has.
struct GuardHandover {
    conn: Arc<tokio::sync::Mutex<Option<Conn>>>,
    relay: Arc<ExtRelay>,
    attention: Arc<Attention>,
    quiet: Arc<AtomicBool>,
}

#[async_trait::async_trait]
impl Handover for GuardHandover {
    async fn handover(&self, page: &dyn Browser, _: CaptchaKind, task_id: &str) -> bool {
        let tab_id = front_current(&self.conn, &self.relay, &self.quiet).await;
        self.attention
            .wait(
                page,
                tab_id,
                true,
                None,
                task_id,
                crate::handover::HANDOVER_TIMEOUT,
            )
            .await
    }
}

pub fn fallbacks(timeout: Duration) -> Vec<Arc<dyn Confirm>> {
    use std::io::IsTerminal;
    fallbacks_for(timeout, std::io::stdin().is_terminal())
}

fn fallbacks_for(timeout: Duration, interactive: bool) -> Vec<Arc<dyn Confirm>> {
    let mut f: Vec<Arc<dyn Confirm>> = vec![Arc::new(NativeDialogConfirm { timeout })];
    if interactive {
        f.push(Arc::new(TtyConfirm));
    }
    f
}

/// Runs the replay on a blocking thread with `Handle::block_on`, which needs no `Send`:
/// rustc cannot prove `Replayer::run` `Send` for every lifetime when it borrows locals (sqlx
/// futures under the replayer's async closures), so awaiting it inline breaks `tokio::spawn`.
async fn replay(
    g: Arc<Guarded>,
    heal: Arc<dyn HealHook>,
    store: FlowStore,
    flow: Flow,
    vars: HashMap<String, String>,
) -> Result<ReplayReport> {
    let rt = tokio::runtime::Handle::current();
    let report = tokio::task::spawn_blocking(move || {
        rt.block_on(Replayer::new(&*g, &*g, &*heal, &store, &irreversible_reason).run(&flow, &vars))
    })
    .await
    .context("replay task")??;
    Ok(report)
}

/// Request ids of the MCP server's commands (its host model is the brain).
pub const HOST_ID_PREFIX: &str = "mcp-";

/// The session tag of an MCP request id (`mcp-<tag>-<n>`).
pub fn session_of(id: &str) -> Option<&str> {
    let (tag, _) = id.strip_prefix(HOST_ID_PREFIX)?.rsplit_once('-')?;
    (!tag.is_empty()).then_some(tag)
}

tokio::task_local! {
    /// The MCP session the request being served came from (`session_of` its id): its tabs
    /// calls work on its own current tab. Unset for the CLI, the dashboard and schedules.
    static SESSION: String;
}

/// The MCP session of the request being served, if any (see [`SESSION`]).
fn session() -> Option<String> {
    SESSION.try_with(Clone::clone).ok()
}

/// The task of the request being served, for Stop: its agent session's, else the CLI's (see
/// `activity::task_key`).
fn task_now() -> String {
    match session() {
        Some(tag) => format!("act:{tag}"),
        None => "act".into(),
    }
}

/// One request of an MCP session in flight (see `Service::seen`); a request that waits long,
/// on an approval or the user, never makes its session look quiet.
struct InFlight<'a> {
    seen: &'a Mutex<HashMap<String, (Instant, u32)>>,
    tag: String,
}

impl<'a> InFlight<'a> {
    fn new(seen: &'a Mutex<HashMap<String, (Instant, u32)>>, tag: &str) -> Self {
        let mut all = lock(seen);
        let e = all.entry(tag.to_string()).or_insert((Instant::now(), 0));
        *e = (Instant::now(), e.1 + 1);
        Self {
            seen,
            tag: tag.to_string(),
        }
    }
}

impl Drop for InFlight<'_> {
    fn drop(&mut self) {
        // Gone when the session disconnected meanwhile.
        if let Some(e) = lock(self.seen).get_mut(&self.tag) {
            *e = (Instant::now(), e.1.saturating_sub(1));
        }
    }
}

/// The site `tab_open` reuses a tab of: the URL's host, for http(s).
fn site_of(url: &str) -> Option<String> {
    let u = reqwest::Url::parse(url).ok()?;
    matches!(u.scheme(), "http" | "https")
        .then(|| u.host_str().map(str::to_ascii_lowercase))
        .flatten()
}

/// A tab name as given: trimmed, at most 40 characters.
fn tab_name(n: &str) -> Result<String> {
    let n = n.trim();
    if n.is_empty() || n.chars().count() > 40 {
        bail!("a tab name has 1 to 40 characters, got {n:?}");
    }
    Ok(n.to_string())
}

/// Fails when another tab than `except` is named `name`.
fn name_free(c: &Conn, name: &str, except: Option<&str>) -> Result<()> {
    match c
        .tabs
        .iter()
        .find(|(id, t)| t.name.as_deref() == Some(name) && Some(id.as_str()) != except)
    {
        Some((id, _)) => bail!("the name {name:?} is taken by tab {id}: pick another"),
        None => Ok(()),
    }
}

/// The attached tab `id` names: its id, else the tab with that name, else `id` as given.
fn named(c: &Conn, id: &str) -> String {
    if c.tabs.contains_key(id) {
        return id.to_string();
    }
    c.tabs
        .iter()
        .find(|(_, t)| t.name.as_deref() == Some(id))
        .map_or_else(|| id.to_string(), |(k, _)| k.clone())
}

/// A CDP WebSocket on this machine. Any other host would get every filled value: it can
/// report a bound origin (`https://bank.test`) for its fake page and the guard would trust it.
fn check_loopback_ws(ws: &str) -> Result<()> {
    let u = reqwest::Url::parse(ws).with_context(|| format!("bad WebSocket URL {ws:?}"))?;
    let host = u.host_str().unwrap_or_default();
    let local = host.eq_ignore_ascii_case("localhost")
        || host
            .trim_start_matches('[')
            .trim_end_matches(']')
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback());
    if u.scheme() != "ws" || !local {
        bail!("refusing to attach to {ws:?}: only ws://127.0.0.1, ws://[::1] or ws://localhost");
    }
    Ok(())
}

fn task_id(id: &str, kind: &str) -> String {
    if id.is_empty() {
        kind.to_string()
    } else {
        format!("{kind}:{id}")
    }
}

/// The browser's product string, best effort: a failure only leaves the version unknown.
async fn chrome_version(cdp: &dyn CdpTransport) -> Option<String> {
    let v = cdp.send(None, "Browser.getVersion", json!({})).await.ok()?;
    v["product"].as_str().map(String::from)
}

/// What to do when the extension is not linked.
fn extension_hint() -> &'static str {
    if crate::setup::host_installed() {
        "open Chrome with the Druzhe extension loaded (its popup shows the link state)"
    } else {
        "run `druzhe setup`, then load the Druzhe extension in Chrome"
    }
}

/// A dropped Chrome or extension connection; the next request reconnects.
fn is_disconnect(e: &anyhow::Error) -> bool {
    e.chain().any(|c| {
        matches!(
            c.downcast_ref::<bagent_core::Error>(),
            Some(bagent_core::Error::Transport(_))
        )
    })
}

#[cfg(test)]
pub(crate) mod tests {

    #[test]
    fn a_new_tab_is_named_by_id_only() {
        assert_eq!(opened_note(&[]), None);
        let one = opened_note(&["42".into()]).unwrap();
        assert!(
            one.contains("new tab 42") && one.contains("`tab_switch` to 42"),
            "{one}"
        );
        assert!(
            opened_note(&["1".into(), "2".into()])
                .unwrap()
                .contains("new tabs 1, 2")
        );
    }

    use super::*;
    use crate::testkit::{FakeBrowser, Fixed, audit_lines, temp_dir};
    use bagent_core::{Action, Decision, Locator, Ref, Step};
    use std::sync::atomic::AtomicUsize;

    async fn svc(name: &str, decision: Decision) -> (Service, Arc<FakeBrowser>, Paths) {
        svc_asking(name, Arc::new(Fixed(decision, AtomicUsize::new(0)))).await
    }

    async fn svc_asking(
        name: &str,
        confirm: Arc<dyn bagent_core::Confirm>,
    ) -> (Service, Arc<FakeBrowser>, Paths) {
        let dir = temp_dir(name);
        let paths = Paths {
            config_dir: dir.join("c"),
            data_dir: dir.join("d"),
            runtime_dir: dir.join("r"),
        };
        let s = Service::from_parts(Parts {
            paths: paths.clone(),
            config: Config::default(),
            store: FlowStore::in_memory().await.unwrap(),
            audit: AuditLog::open(&paths.audit_log()).unwrap(),
            vault: Vault::from_toml("email = \"me@x.test\"").unwrap(),
            confirm,
        });
        let fake = Arc::new(FakeBrowser::new("https://shop.test/form"));
        s.set_browser(fake.clone()).await;
        (s, fake, paths)
    }

    async fn call(s: &Service, cmd: Value) -> Response {
        let req: Request = serde_json::from_value(cmd).unwrap();
        s.handle(req).await
    }

    fn flow_json(name: &str) -> String {
        let f = Flow {
            id: format!("id-{name}"),
            name: name.into(),
            version: 1,
            url_patterns: vec!["https://shop.test/*".into()],
            vars: vec!["q".into()],
            steps: vec![
                Step {
                    action: Action::Fill {
                        target: Locator::role("button", "Next").into(),
                        value: "%q%".into(),
                    },
                    locators: vec![],
                    postcondition: None,
                    irreversible: false,
                    note: None,
                },
                Step {
                    action: Action::Click {
                        target: Locator::role("button", "Submit").into(),
                    },
                    locators: vec![],
                    postcondition: None,
                    irreversible: false,
                    note: None,
                },
            ],
            created_at: 1,
            updated_at: 1,
        };
        serde_json::to_string(&f).unwrap()
    }

    #[tokio::test]
    async fn the_screencast_never_targets_the_dashboard() {
        // A tab navigated to the dashboard after attach is neither cast nor recorded.
        use crate::record::Source as _;
        let fake = Arc::new(FakeBrowser::new("https://shop.test/"));
        let cdp: Arc<dyn CdpTransport> = crate::record::fake::cdp();
        let tab = TabConn {
            tab: None,
            owner: None,
            cdp: Some(cdp),
            session: Some("S".into()),
            browser: fake.clone(),
            page: None,
            name: None,
            task: None,
            keep: false,
        };
        let conn = Arc::new(tokio::sync::Mutex::new(Some(Conn {
            tabs: HashMap::from([("1".to_string(), tab)]),
            current: Some("1".into()),
            shown: Some("1".into()),
            ..Conn::new(None, None)
        })));
        let fence = Arc::new(Fence::default());
        *lock(&fence.ui_port) = Some(48125);
        let src = ConnSource { conn, fence };
        assert!(src.target().await.is_some());
        *fake.url.lock().unwrap() = "http://localhost:48125/#token=t".into();
        assert!(src.target().await.is_none());
    }

    #[tokio::test]
    async fn the_dashboard_tab_is_hidden_and_unreachable() {
        // H5: the model attached to the dashboard tab and approved its own confirmation.
        let (s, fake, _) = svc("fence", Decision::Approve).await;
        s.set_ui_port(48123);
        // Another process's dashboard, announced in the runtime dir.
        std::fs::create_dir_all(&s.paths.runtime_dir).unwrap();
        std::fs::write(s.paths.ui_port_file(), "48124\n").unwrap();
        let tab = |id: &str, url: &str| Tab {
            id: id.into(),
            url: url.into(),
            ..Tab::default()
        };
        let shown = s.visible(vec![
            tab("1", "http://127.0.0.1:48123/#token=t"),
            tab("2", "http://localhost:48123/runs"),
            tab("3", "https://shop.test/"),
            tab("4", "http://127.0.0.1:48124/"),
        ]);
        assert_eq!(shown.len(), 1);
        assert_eq!(shown[0].id, "3");

        let go = json!({"id": "1", "action": "act",
                        "step": {"action": "navigate", "url": "http://127.0.0.1:48123/"}});
        assert!(!call(&s, go).await.success);
        *fake.url.lock().unwrap() = "http://127.0.0.1:48123/#token=t".into();
        let click = json!({"id": "2", "action": "act",
                           "step": {"action": "click", "target": {"ref": "e1"}}});
        assert!(!call(&s, click).await.success);
        assert!(s.take_snapshot(&SnapshotOpts::default()).await.is_err());
        assert!(s.read_raw(None).await.is_err());
        assert!(fake.acts.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn snapshot_text_is_fenced_as_untrusted() {
        let (s, _, _) = svc("snap", Decision::Deny).await;
        let r = call(
            &s,
            json!({"id": "1", "action": "snapshot", "opts": {"interactive": true}}),
        )
        .await;
        assert!(r.success, "{r:?}");
        assert_eq!(r.id, "1");
        let d = r.data.unwrap();
        let text = d["text"].as_str().unwrap();
        assert!(text.contains("button \"Submit\""));
        assert_ne!(
            text,
            "- button \"Next\" [ref=e1]\n- button \"Submit\" [ref=e2]"
        );
        assert_eq!(d["refs"], 2);
    }

    #[tokio::test]
    async fn act_click_by_ref_runs_and_is_audited() {
        let (s, fake, paths) = svc("act", Decision::Deny).await;
        let r = call(
            &s,
            json!({"id": "7", "action": "act",
            "step": {"action": "click", "target": {"ref": "e1"}}}),
        )
        .await;
        assert!(r.success, "{r:?}");
        assert_eq!(
            fake.acts.lock().unwrap()[0],
            Action::Click {
                target: Ref(1).into()
            }
        );
        let lines = audit_lines(&paths.audit_log());
        assert_eq!(lines[0]["task_id"], "act:7");
    }

    #[tokio::test]
    async fn act_submit_denied_is_an_error() {
        let (s, fake, _) = svc("deny", Decision::Deny).await;
        let r = call(
            &s,
            json!({"action": "act",
            "step": {"action": "click", "target": {"ref": "e2"}}}),
        )
        .await;
        assert!(!r.success);
        assert!(r.error.unwrap().contains("denied"));
        assert!(fake.acts.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn act_respects_request_allowlist() {
        let (s, fake, _) = svc("allow", Decision::Approve).await;
        let r = call(
            &s,
            json!({"action": "act", "allow": ["other.test"],
            "step": {"action": "press", "key": "Tab"}}),
        )
        .await;
        assert!(!r.success);
        assert!(fake.acts.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn read_is_fenced() {
        let (s, _, _) = svc("read", Decision::Deny).await;
        let r = call(&s, json!({"action": "read"})).await;
        let text = r.data.unwrap()["text"].as_str().unwrap().to_string();
        assert!(text.contains("Hello page") && text != "Hello page");
    }

    #[tokio::test]
    async fn flow_import_list_show_export_delete() {
        let (s, _, _) = svc("flows", Decision::Deny).await;
        let r = call(
            &s,
            json!({"action": "flow_import", "json": flow_json("apply")}),
        )
        .await;
        assert!(r.success, "{r:?}");
        let list = call(&s, json!({"action": "flow_list"})).await.data.unwrap();
        assert_eq!(list["flows"][0]["name"], "apply");
        assert_eq!(list["flows"][0]["steps"], 2);
        let show = call(&s, json!({"action": "flow_show", "name": "apply"})).await;
        assert_eq!(show.data.unwrap()["steps"].as_array().unwrap().len(), 2);
        let exp = call(&s, json!({"action": "flow_export", "name": "apply"})).await;
        let exported: Flow =
            serde_json::from_str(exp.data.unwrap()["json"].as_str().unwrap()).unwrap();
        assert_eq!(exported.name, "apply");
        let del = call(&s, json!({"action": "flow_delete", "name": "apply"})).await;
        assert_eq!(del.data.unwrap()["deleted"], true);
        let gone = call(&s, json!({"action": "flow_show", "name": "apply"})).await;
        assert!(!gone.success);
    }

    #[tokio::test]
    async fn flow_run_substitutes_vars_and_confirms_submit() {
        let (s, fake, _) = svc("run", Decision::Approve).await;
        call(
            &s,
            json!({"action": "flow_import", "json": flow_json("apply")}),
        )
        .await;
        let r = call(
            &s,
            json!({"action": "flow_run", "name": "apply", "vars": {"q": "hi"}}),
        )
        .await;
        assert!(r.success, "{r:?}");
        let d = r.data.unwrap();
        assert_eq!(d["outcome"], "done", "{d}");
        assert_eq!(d["llm_calls"], 0);
        let acts = fake.acts.lock().unwrap();
        assert_eq!(acts.len(), 2);
        assert!(matches!(&acts[0], Action::Fill { value, .. } if value == "hi"));
    }

    #[tokio::test]
    async fn take_over_pauses_the_tab_and_stop_refuses_until_a_new_task() {
        let (s, fake, _) = svc("takeover", Decision::Approve).await;
        let act = json!({"id": "mcp-1", "action": "act",
                         "step": {"action": "click", "target": {"ref": "e1"}}});
        s.activity.takeover(EMBEDDED, true);
        let r = call(&s, act.clone()).await;
        assert!(
            r.error
                .as_deref()
                .unwrap()
                .contains("paused: the user is driving"),
            "{r:?}"
        );
        assert!(fake.acts.lock().unwrap().is_empty());
        s.activity.takeover(EMBEDDED, false);
        ok(&s, act.clone()).await;

        s.activity.stop(None);
        let r = call(&s, act.clone()).await;
        assert!(
            r.error
                .as_deref()
                .unwrap()
                .contains("stopped: the user pressed Stop"),
            "{r:?}"
        );
        // The host starting a flow does not undo Stop; the user starting one does.
        s.start_run("mcp-2");
        assert!(!call(&s, act.clone()).await.success);
        s.start_run("dash-1");
        ok(&s, act).await;
        assert_eq!(fake.acts.lock().unwrap().len(), 2);
    }

    #[tokio::test]
    async fn stop_refuses_only_the_stopped_agent() {
        let (s, fake, _) = svc("stop-one", Decision::Approve).await;
        let act = |id: &str| {
            json!({"id": id, "action": "act",
                   "step": {"action": "click", "target": {"ref": "e1"}}})
        };
        ok(&s, act("mcp-s1-1")).await;
        ok(&s, act("mcp-s2-1")).await;
        // The user presses Stop on the page both used: the last to act there is stopped.
        s.activity.stop_tab(EMBEDDED);
        let r = call(&s, act("mcp-s2-2")).await;
        assert!(
            r.error.as_deref().unwrap().contains("pressed Stop"),
            "{r:?}"
        );
        ok(&s, act("mcp-s1-2")).await;
        // The CLI is its own task too.
        ok(&s, act("cli-1")).await;
        assert_eq!(fake.acts.lock().unwrap().len(), 4);
    }

    /// Opens a question and never answers it.
    struct Unanswered(Notify);

    #[async_trait::async_trait]
    impl bagent_core::Confirm for Unanswered {
        async fn confirm(&self, _: &bagent_core::ConfirmRequest) -> bagent_core::Result<Decision> {
            self.0.notify_one();
            std::future::pending().await
        }
    }

    #[tokio::test]
    async fn stop_withdraws_a_host_acts_open_confirmation() {
        let asked = Arc::new(Unanswered(Notify::new()));
        let (s, fake, _) = svc_asking("stop-ask", asked.clone()).await;
        let s = Arc::new(s);
        let s2 = s.clone();
        let act = tokio::spawn(async move {
            call(
                &s2,
                json!({"id": "mcp-1", "action": "act",
                       "step": {"action": "click", "target": {"ref": "e2"}}}),
            )
            .await
        });
        asked.0.notified().await;
        assert_eq!(lock(&s.runs).len(), 1, "the act is stoppable while it asks");
        s.activity.stop(None);
        let r = tokio::time::timeout(Duration::from_secs(5), act)
            .await
            .expect("Stop withdrew the question")
            .unwrap();
        assert!(
            r.error
                .as_deref()
                .unwrap()
                .contains("stopped: the user pressed Stop"),
            "{r:?}"
        );
        assert!(fake.acts.lock().unwrap().is_empty());
        assert!(lock(&s.runs).is_empty());
    }

    #[tokio::test]
    async fn steps_and_a_flow_recap_reach_the_dashboard() {
        let (s, _, _) = svc("activity", Decision::Approve).await;
        let s = Arc::new(s);
        let mut events = s.activity().subscribe();
        let workers = s.start_workers();
        call(
            &s,
            json!({"action": "flow_import", "json": flow_json("apply")}),
        )
        .await;
        let d = ok(
            &s,
            json!({"action": "flow_run", "name": "apply", "vars": {"q": "hi"}}),
        )
        .await;
        assert_eq!(d["outcome"], "done", "{d}");
        let mut seen = Vec::new();
        while seen
            .last()
            .is_none_or(|(n, _): &(&str, Value)| *n != "run_recap")
        {
            let e = tokio::time::timeout(Duration::from_secs(5), events.recv())
                .await
                .expect("a recap")
                .unwrap();
            seen.push(e);
        }
        let steps: Vec<_> = seen.iter().filter(|(n, _)| *n == "run_step").collect();
        assert_eq!(steps.len(), 2, "{seen:?}");
        assert_eq!(steps[0].1["task_id"], "flow:apply");
        let recap = &seen.last().unwrap().1;
        assert_eq!(recap["flow"], "apply", "{recap}");
        assert_eq!(recap["steps"], 2, "{recap}");
        workers.iter().for_each(tokio::task::JoinHandle::abort);
    }

    /// Tabs by browser id for `TabsBrowser`; opened ones are numbered from 100.
    #[derive(Default)]
    struct FakeHost {
        tabs: Mutex<HashMap<String, Arc<FakeBrowser>>>,
        current: Mutex<Option<String>>,
        closed: Mutex<Vec<String>>,
        opened: AtomicUsize,
    }

    #[async_trait::async_trait]
    impl TabHost for FakeHost {
        async fn current(&self) -> Option<Arc<dyn Browser>> {
            let id = lock(&self.current).clone()?;
            let b: Arc<dyn Browser> = lock(&self.tabs).get(&id)?.clone();
            Some(b)
        }
        async fn open(&self, url: &str) -> Result<String> {
            let id = (100 + self.opened.fetch_add(1, Ordering::SeqCst)).to_string();
            lock(&self.tabs).insert(id.clone(), Arc::new(FakeBrowser::new(url)));
            *lock(&self.current) = Some(id.clone());
            Ok(id)
        }
        async fn switch(&self, id: &str) -> Result<()> {
            if !lock(&self.tabs).contains_key(id) {
                bail!("no tab {id}");
            }
            *lock(&self.current) = Some(id.into());
            Ok(())
        }
        async fn close(&self, id: &str) -> Result<()> {
            lock(&self.tabs).remove(id).context("no such tab")?;
            lock(&self.closed).push(id.into());
            let mut cur = lock(&self.current);
            if cur.as_deref() == Some(id) {
                *cur = None;
            }
            Ok(())
        }
    }

    #[tokio::test]
    async fn tabs_browser_maps_flow_aliases_to_the_tabs_it_opens() {
        let home = Arc::new(FakeBrowser::new("https://shop.test/form"));
        let host = FakeHost::default();
        lock(&host.tabs).insert("home".into(), home.clone());
        *lock(&host.current) = Some("home".into());
        let b = TabsBrowser::new(host, Some("home".into()));
        let open = |tab: &str| Action::OpenTab {
            url: "https://mail.test/inbox".into(),
            tab: tab.into(),
        };
        let switch = |tab: &str| Action::SwitchTab { tab: tab.into() };

        let out = b.act(&open("t2")).await.unwrap();
        assert_eq!(out.url, "https://mail.test/inbox");
        assert!(out.navigated, "refs of the old tab are void");
        let click = Action::Click {
            target: Ref(1).into(),
        };
        b.act(&click).await.unwrap();
        let mail = lock(&b.host.tabs)["100"].clone();
        assert_eq!(*lock(&mail.acts), vec![click.clone()]);

        b.act(&switch("t1")).await.unwrap();
        assert_eq!(b.url().await.unwrap(), "https://shop.test/form");
        b.act(&click).await.unwrap();
        assert_eq!(lock(&home.acts).len(), 1);

        b.act(&Action::CloseTab { tab: "t2".into() }).await.unwrap();
        assert_eq!(*lock(&b.host.closed), vec!["100".to_string()]);
        let e = b.act(&switch("t2")).await.unwrap_err();
        assert!(e.to_string().contains("t2"), "{e}");
        let e = b.act(&switch("t9")).await.unwrap_err();
        assert!(e.to_string().contains("t9"), "{e}");

        // The current tab closed: tab actions still run, nothing else does.
        b.act(&Action::CloseTab { tab: "t1".into() }).await.unwrap();
        assert_eq!(b.url().await.unwrap(), "about:blank");
        assert!(b.act(&click).await.is_err());
        b.act(&open("t2")).await.unwrap();
        assert_eq!(b.url().await.unwrap(), "https://mail.test/inbox");
    }

    #[tokio::test]
    async fn flow_run_switches_tabs_through_the_service() {
        let (s, fake, _) = svc("runtabs", Decision::Approve).await;
        let b = Arc::new(FakeBrowser::new("https://b.test/editor"));
        s.add_test_tab("B", b.clone(), true).await;
        let mut f: Flow = serde_json::from_str(&flow_json("tabs")).unwrap();
        let tab = |action| Step {
            action,
            locators: vec![],
            postcondition: None,
            irreversible: false,
            note: None,
        };
        // t1 is the tab current when the run starts.
        f.steps = vec![
            f.steps[0].clone(),
            tab(Action::SwitchTab { tab: "t1".into() }),
            tab(Action::SwitchTab { tab: "t2".into() }),
        ];
        let json = serde_json::to_string(&f).unwrap();
        call(&s, json!({"action": "flow_import", "json": json})).await;
        let r = call(
            &s,
            json!({"action": "flow_run", "name": "tabs", "vars": {"q": "hi"}}),
        )
        .await;
        let d = r.data.unwrap();
        assert_eq!(d["outcome"], "needs_heal", "{d}");
        assert_eq!(d["step_index"], 2);
        assert_eq!(fake.acts.lock().unwrap().len(), 1);
        assert!(b.acts.lock().unwrap().is_empty());
        assert_eq!(s.current_tab_id().await.as_deref(), Some(EMBEDDED));
    }

    #[tokio::test]
    async fn flow_run_denied_submit_stops() {
        let (s, fake, paths) = svc("rundeny", Decision::Deny).await;
        call(
            &s,
            json!({"action": "flow_import", "json": flow_json("apply")}),
        )
        .await;
        let r = call(
            &s,
            json!({"action": "flow_run", "name": "apply", "vars": {"q": "hi"}}),
        )
        .await;
        let d = r.data.unwrap();
        assert_eq!(d["outcome"], "denied");
        assert_eq!(d["step_index"], 1);
        assert_eq!(fake.acts.lock().unwrap().len(), 1);
        let lines = audit_lines(&paths.audit_log());
        assert_eq!(lines.last().unwrap()["decision"], "denied");
    }

    /// Answers nothing within its timeout.
    struct TimedOut;

    #[async_trait::async_trait]
    impl bagent_core::Confirm for TimedOut {
        async fn confirm(&self, _: &bagent_core::ConfirmRequest) -> bagent_core::Result<Decision> {
            Err(bagent_core::Error::Denied(
                "approval_timeout: nobody answered in 120s".into(),
            ))
        }
    }

    #[tokio::test]
    async fn flow_run_unanswered_submit_is_not_denied() {
        let (s, fake, paths) = svc_asking("rununanswered", Arc::new(TimedOut)).await;
        call(
            &s,
            json!({"action": "flow_import", "json": flow_json("apply")}),
        )
        .await;
        let r = call(
            &s,
            json!({"action": "flow_run", "name": "apply", "vars": {"q": "hi"}}),
        )
        .await;
        let d = r.data.unwrap();
        assert_eq!(d["outcome"], "unanswered", "{d}");
        assert!(
            d["reason"]
                .as_str()
                .unwrap()
                .starts_with("approval_timeout: "),
            "{d}"
        );
        assert_eq!(fake.acts.lock().unwrap().len(), 1);
        let last = audit_lines(&paths.audit_log()).pop().unwrap();
        assert_eq!(last["decision"], "unanswered", "{last}");
    }

    #[tokio::test]
    async fn flow_run_missing_var_fails() {
        let (s, fake, _) = svc("runvar", Decision::Approve).await;
        call(
            &s,
            json!({"action": "flow_import", "json": flow_json("apply")}),
        )
        .await;
        let r = call(&s, json!({"action": "flow_run", "name": "apply"})).await;
        assert!(r.error.unwrap().contains("q"));
        assert!(fake.acts.lock().unwrap().is_empty());
    }

    struct Recording(Mutex<Vec<bagent_core::ConfirmRequest>>);

    #[async_trait::async_trait]
    impl Confirm for Recording {
        async fn confirm(
            &self,
            req: &bagent_core::ConfirmRequest,
        ) -> bagent_core::Result<Decision> {
            lock(&self.0).push(req.clone());
            Ok(Decision::Approve)
        }
    }

    #[tokio::test]
    async fn replay_confirmation_names_task_run_and_action() {
        let (mut s, _, _) = svc("confreq", Decision::Approve).await;
        let rec = Arc::new(Recording(Mutex::default()));
        s.confirm = rec.clone();
        call(
            &s,
            json!({"action": "flow_import", "json": flow_json("apply")}),
        )
        .await;
        let r = call(
            &s,
            json!({"id": "u-1", "action": "flow_run", "name": "apply", "vars": {"q": "hi"}}),
        )
        .await;
        let d = r.data.unwrap();
        assert_eq!(d["daemon_run_id"], "u-1", "{d}");
        let asked = lock(&rec.0);
        assert_eq!(asked.len(), 1);
        assert_eq!(asked[0].task_id, "flow:apply");
        assert_eq!(asked[0].run_id.as_deref(), Some("u-1"));
        assert!(matches!(asked[0].action, Action::Click { .. }));
        // Finished runs are no longer cancellable.
        assert!(!s.cancel_run("u-1"));
    }

    #[tokio::test]
    async fn live_act_confirmation_keeps_placeholders() {
        let (mut s, fake, _) = svc("confact", Decision::Approve).await;
        let rec = Arc::new(Recording(Mutex::default()));
        s.confirm = rec.clone();
        let r = call(
            &s,
            json!({"id": "9", "action": "act",
            "step": {"action": "click", "target": {"ref": "e2"}}}),
        )
        .await;
        assert!(r.success, "{r:?}");
        let asked = lock(&rec.0);
        assert_eq!(asked[0].task_id, "act:9");
        assert_eq!(asked[0].run_id, None);
        assert_eq!(fake.acts.lock().unwrap().len(), 1);
    }

    /// Holds each action until the test lets it go.
    struct Gate {
        inner: FakeBrowser,
        acted: Notify,
        go: Notify,
    }

    #[async_trait::async_trait]
    impl Browser for Gate {
        async fn snapshot(&self, o: &SnapshotOpts) -> bagent_core::Result<Snapshot> {
            self.inner.snapshot(o).await
        }
        async fn act(&self, a: &Action) -> bagent_core::Result<bagent_core::ActOutcome> {
            let out = self.inner.act(a).await;
            self.acted.notify_one();
            self.go.notified().await;
            out
        }
        async fn read_text(&self, t: Option<&Target>) -> bagent_core::Result<String> {
            self.inner.read_text(t).await
        }
        async fn url(&self) -> bagent_core::Result<String> {
            self.inner.url().await
        }
        async fn check(&self, c: &bagent_core::Postcondition) -> bagent_core::Result<bool> {
            self.inner.check(c).await
        }
    }

    #[tokio::test]
    async fn cancel_stops_replay_between_steps() {
        let (s, _, _) = svc("cancel", Decision::Approve).await;
        let s = Arc::new(s);
        let gate = Arc::new(Gate {
            inner: FakeBrowser::new("https://shop.test/form"),
            acted: Notify::new(),
            go: Notify::new(),
        });
        s.set_browser(gate.clone()).await;
        call(
            &s,
            json!({"action": "flow_import", "json": flow_json("apply")}),
        )
        .await;
        assert!(!s.cancel_run("u-2"));
        let s2 = s.clone();
        let run = tokio::spawn(async move {
            call(
                &s2,
                json!({"id": "u-2", "action": "flow_run", "name": "apply", "vars": {"q": "hi"}}),
            )
            .await
        });
        gate.acted.notified().await;
        assert!(s.cancel_run("u-2"));
        gate.go.notify_one();
        let r = run.await.unwrap();
        let d = r.data.unwrap();
        assert_eq!(d["outcome"], "cancelled", "{d}");
        // Step 1 ran, the submit never did.
        assert_eq!(gate.inner.acts.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn a_ref_from_an_older_snapshot_is_refused() {
        // M10: another client's snapshot renumbers refs; the host's e1 may be a new element.
        let (s, fake, _) = svc("stale", Decision::Approve).await;
        let snap = json!({"action": "snapshot", "opts": {"interactive": true}});
        let mine = call(&s, snap.clone()).await.data.unwrap()["generation"].clone();
        call(&s, snap.clone()).await;
        let click = |generation: Value| {
            json!({"action": "act", "generation": generation,
                   "step": {"action": "click", "target": {"ref": "e1"}}})
        };
        let r = call(&s, click(mine)).await;
        let e = r.error.unwrap();
        assert!(
            e.contains("stale ref") && e.contains("take a new snapshot"),
            "{e}"
        );
        assert!(fake.acts.lock().unwrap().is_empty());
        let now = call(&s, snap.clone()).await.data.unwrap()["generation"].clone();
        let r = call(&s, click(now.clone())).await;
        assert!(r.success, "{r:?}");
        // A navigation voids refs too.
        let go =
            json!({"action": "act", "step": {"action": "navigate", "url": "https://shop.test/b"}});
        assert!(call(&s, go).await.success);
        assert!(!call(&s, click(now)).await.success);
    }

    #[tokio::test]
    async fn host_acts_wait_for_a_running_replay() {
        // M10: a dashboard flow_run and a host act never interleave on the tab.
        let (s, _, _) = svc("mutex", Decision::Approve).await;
        let s = Arc::new(s);
        let gate = Arc::new(Gate {
            inner: FakeBrowser::new("https://shop.test/form"),
            acted: Notify::new(),
            go: Notify::new(),
        });
        s.set_browser(gate.clone()).await;
        call(
            &s,
            json!({"action": "flow_import", "json": flow_json("apply")}),
        )
        .await;
        let s2 = s.clone();
        let run = tokio::spawn(async move {
            call(
                &s2,
                json!({"id": "u-3", "action": "flow_run", "name": "apply", "vars": {"q": "hi"}}),
            )
            .await
        });
        gate.acted.notified().await;
        let s3 = s.clone();
        let act = tokio::spawn(async move {
            call(
                &s3,
                json!({"action": "act", "step": {"action": "press", "key": "Tab"}}),
            )
            .await
        });
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(!act.is_finished(), "the act ran inside the replay");
        // Release the fill; the submit and then the act each reach the gate in turn.
        for _ in 0..2 {
            gate.go.notify_one();
            gate.acted.notified().await;
        }
        gate.go.notify_one();
        assert_eq!(run.await.unwrap().data.unwrap()["outcome"], "done");
        assert!(act.await.unwrap().success);
        let acts = gate.inner.acts.lock().unwrap();
        assert!(
            matches!(acts.last(), Some(Action::Press { .. })),
            "{acts:?}"
        );
        assert_eq!(acts.len(), 3);
    }

    /// A browser connection that opens tabs `T1`, `T2`... next to the user's tab `U`.
    #[derive(Default)]
    pub(crate) struct FakeChrome {
        sent: Mutex<Vec<(String, Value)>>,
        opened: Mutex<Vec<String>>,
    }

    impl FakeChrome {
        fn sent(&self, method: &str) -> Vec<Value> {
            lock(&self.sent)
                .iter()
                .filter(|(m, _)| m == method)
                .map(|(_, p)| p.clone())
                .collect()
        }
    }

    #[async_trait::async_trait]
    impl CdpTransport for FakeChrome {
        async fn send(
            &self,
            _: Option<&str>,
            method: &str,
            params: Value,
        ) -> bagent_core::Result<Value> {
            lock(&self.sent).push((method.into(), params.clone()));
            Ok(match method {
                "Target.createTarget" => {
                    let mut o = lock(&self.opened);
                    let id = format!("T{}", o.len() + 1);
                    o.push(id.clone());
                    json!({"targetId": id})
                }
                "Target.attachToTarget" => {
                    json!({"sessionId": format!("S-{}", params["targetId"])})
                }
                // A new tab has loaded its page (`wait_opened`).
                "Runtime.evaluate" if params["expression"].to_string().contains("about:blank") => {
                    json!({"result": {"value": true}})
                }
                "Target.getTargets" => {
                    let mut infos = vec![json!({"targetId": "U", "type": "page",
                                                "url": "https://user.test/", "title": "U"})];
                    for id in lock(&self.opened).iter() {
                        infos.push(json!({"targetId": id, "type": "page",
                                          "url": "https://a.test/", "title": id}));
                    }
                    json!({"targetInfos": infos})
                }
                _ => json!({}),
            })
        }
        fn events(&self) -> tokio::sync::broadcast::Receiver<bagent_cdp::Event> {
            tokio::sync::broadcast::channel(1).1
        }
    }

    async fn direct(name: &str) -> (Service, Arc<FakeChrome>) {
        let (s, _, _) = svc(name, Decision::Approve).await;
        let chrome = fake_chrome(&s).await;
        (s, chrome)
    }

    /// Connects `s` to a fake Chrome in direct mode (no tab attached).
    pub(crate) async fn fake_chrome(s: &Service) -> Arc<FakeChrome> {
        let chrome = Arc::new(FakeChrome::default());
        *s.conn.lock().await = Some(Conn::new(
            Some(Source::Direct(FAKE_WS.into())),
            Some(chrome.clone()),
        ));
        chrome
    }

    const FAKE_WS: &str = "ws://127.0.0.1:1/devtools/browser/x";

    async fn ok(s: &Service, cmd: Value) -> Value {
        let r = call(s, cmd).await;
        assert!(r.success, "{r:?}");
        r.data.unwrap()
    }

    /// Links a fake extension to `s`. On `reload` it drops the link and links again when
    /// `reloads`, else it ignores the message (a build from before it).
    fn link_extension(s: &Service, reloads: bool) {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
        let (ours, theirs) = tokio::io::duplex(1 << 16);
        let (r, w) = tokio::io::split(theirs);
        let relay = s.relay.clone();
        tokio::spawn(async move { relay.serve(r, w).await });
        let again = s.relay.clone();
        tokio::spawn(async move {
            let (r, mut w) = tokio::io::split(ours);
            let mut lines = BufReader::new(r).lines();
            w.write_all(b"{\"type\":\"hello\",\"ext_version\":\"0.3.0\"}\n")
                .await
                .unwrap();
            while let Ok(Some(l)) = lines.next_line().await {
                let m: Value = serde_json::from_str(&l).unwrap();
                if m["type"] == "reload" && reloads {
                    drop((lines, w));
                    tokio::time::sleep(Duration::from_millis(300)).await;
                    let (ours, theirs) = tokio::io::duplex(1 << 16);
                    let (r, w) = tokio::io::split(theirs);
                    tokio::spawn(async move { again.serve(r, w).await });
                    let (_r, mut w) = tokio::io::split(ours);
                    w.write_all(b"{\"type\":\"hello\",\"ext_version\":\"0.3.0\"}\n")
                        .await
                        .unwrap();
                    // Keep the new link open for the rest of the test.
                    std::future::pending::<()>().await;
                    return;
                }
            }
        });
    }

    async fn extension_service(name: &str) -> Service {
        let dir = temp_dir(name);
        let paths = Paths {
            config_dir: dir.join("c"),
            data_dir: dir.join("d"),
            runtime_dir: dir.join("r"),
        };
        let mut config = Config::default();
        config.chrome.mode = ChromeMode::Extension;
        Service::from_parts(Parts {
            paths: paths.clone(),
            config,
            store: FlowStore::in_memory().await.unwrap(),
            audit: AuditLog::open(&paths.audit_log()).unwrap(),
            vault: Vault::from_toml("").unwrap(),
            confirm: Arc::new(Fixed(Decision::Deny, AtomicUsize::new(0))),
        })
    }

    #[tokio::test]
    async fn an_agent_with_no_tab_opens_its_own_never_the_users_active_tab() {
        // Hosts that act or navigate without `tab_open` used to take the user's active tab:
        // outside Druzhe's group, and the user's page changed under them.
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
        let s = extension_service("ext-own-tab").await;
        let (ours, theirs) = tokio::io::duplex(1 << 16);
        let (r, w) = tokio::io::split(theirs);
        let relay = s.relay.clone();
        tokio::spawn(async move { relay.serve(r, w).await });
        let asked = Arc::new(Mutex::new(Vec::<String>::new()));
        let log = asked.clone();
        tokio::spawn(async move {
            let (r, mut w) = tokio::io::split(ours);
            let mut lines = BufReader::new(r).lines();
            w.write_all(b"{\"type\":\"hello\",\"ext_version\":\"0.3.0\"}\n")
                .await
                .unwrap();
            while let Ok(Some(l)) = lines.next_line().await {
                let m: Value = serde_json::from_str(&l).unwrap();
                let kind = m["type"].as_str().unwrap_or_default().to_string();
                lock(&log).push(format!("{kind} {}", m["tab_id"]));
                let reply = match kind.as_str() {
                    "list_tabs" => json!({"type": "tabs", "tabs": [
                        {"id": 5, "url": "https://user.test/", "title": "Mine", "active": true,
                         "allowed": true}
                    ]}),
                    "open_tab" => json!({"type": "opened", "tab_id": 9}),
                    "attach" => json!({"type": "attached", "tab_id": m["tab_id"]}),
                    "cdp" => json!({"type": "cdp_result", "id": m["id"], "result": {}}),
                    _ => continue,
                };
                w.write_all(format!("{reply}\n").as_bytes()).await.unwrap();
            }
        });
        assert!(s.relay.wait_connected(Duration::from_secs(2)).await);
        // The outcome on this bare fake does not matter; which tab it chose does.
        let _ = tokio::time::timeout(
            Duration::from_secs(5),
            call(
                &s,
                json!({"action": "act", "step": {"action": "scroll", "dy": 100}}),
            ),
        )
        .await;
        let asked = lock(&asked).clone();
        assert!(asked.iter().any(|m| m.starts_with("open_tab")), "{asked:?}");
        assert!(!asked.iter().any(|m| m == "attach 5"), "{asked:?}");
    }

    #[tokio::test]
    async fn extension_reload_waits_for_the_link_to_drop_and_come_back() {
        let s = extension_service("ext-reload").await;
        link_extension(&s, true);
        assert!(s.relay.wait_connected(Duration::from_secs(2)).await);
        let r = ok(&s, json!({"action": "extension_reload"})).await;
        assert_eq!(r["connected"], true, "{r}");
    }

    #[tokio::test]
    async fn an_extension_that_ignores_reload_is_reported_not_reloaded() {
        let s = extension_service("ext-noreload").await;
        link_extension(&s, false);
        assert!(s.relay.wait_connected(Duration::from_secs(2)).await);
        let r = call(&s, json!({"action": "extension_reload"})).await;
        assert!(!r.success);
        assert!(format!("{r:?}").contains("did not reload"), "{r:?}");
    }

    #[tokio::test]
    async fn tabs_are_listed_without_attaching_one() {
        // Listing must not need a tab the extension lets us use: with none allowed it used
        // to fail with the attach error.
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
        let dir = temp_dir("ext-tabs");
        let paths = Paths {
            config_dir: dir.join("c"),
            data_dir: dir.join("d"),
            runtime_dir: dir.join("r"),
        };
        let mut config = Config::default();
        config.chrome.mode = ChromeMode::Extension;
        let s = Service::from_parts(Parts {
            paths: paths.clone(),
            config,
            store: FlowStore::in_memory().await.unwrap(),
            audit: AuditLog::open(&paths.audit_log()).unwrap(),
            vault: Vault::from_toml("").unwrap(),
            confirm: Arc::new(Fixed(Decision::Deny, AtomicUsize::new(0))),
        });
        let (ours, theirs) = tokio::io::duplex(1 << 16);
        let (r, w) = tokio::io::split(theirs);
        let relay = s.relay.clone();
        tokio::spawn(async move { relay.serve(r, w).await });
        let (r, mut w) = tokio::io::split(ours);
        let mut lines = BufReader::new(r).lines();
        w.write_all(b"{\"type\":\"hello\",\"ext_version\":\"0.3.0\"}\n")
            .await
            .unwrap();
        tokio::spawn(async move {
            while let Ok(Some(l)) = lines.next_line().await {
                let m: Value = serde_json::from_str(&l).unwrap();
                let reply = match m["type"].as_str() {
                    Some("list_tabs") => json!({"type": "tabs", "tabs": [
                        {"id": 5, "url": "https://x.test/", "title": "X", "active": true}
                    ]}),
                    Some("attach") => json!({"type": "error", "message": "tab not allowed"}),
                    _ => continue,
                };
                w.write_all(format!("{reply}\n").as_bytes()).await.unwrap();
            }
        });
        for _ in 0..100 {
            if s.relay.is_connected() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let list = ok(&s, json!({"action": "tabs"})).await;
        assert_eq!(list["tabs"][0]["id"], "5", "{list}");
        assert_eq!(list["tabs"][0]["allowed"], false);
        assert!(list["current"].is_null());
    }

    #[tokio::test]
    async fn direct_mode_opens_switches_and_closes_its_own_tabs() {
        let (s, chrome) = direct("direct-tabs").await;
        let t = ok(&s, json!({"action": "tab_open", "url": "https://a.test/"})).await;
        assert_eq!(t["tab"]["id"], "T1");
        // Druzhe's own tabs open without coming to the front (`background`, on by default).
        assert_eq!(
            chrome.sent("Target.createTarget"),
            [json!({"url": "https://a.test/", "background": true})]
        );
        ok(&s, json!({"action": "tab_open", "url": "https://a.test/"})).await;

        let list = ok(&s, json!({"action": "tabs"})).await;
        assert_eq!(list["current"], "T2");
        let row = |id: &str| {
            list["tabs"]
                .as_array()
                .unwrap()
                .iter()
                .find(|t| t["id"] == id)
                .cloned()
                .unwrap()
        };
        assert_eq!(row("T1")["owner"], "agent");
        assert_eq!(row("T1")["allowed"], true);
        assert_eq!(row("T2")["current"], true);
        assert!(row("U").get("owner").is_none());
        assert_eq!(row("U")["allowed"], false);

        // A user tab nobody handed over is refused without any_tab.
        let r = call(&s, json!({"action": "tab_switch", "tab_id": "U"})).await;
        assert!(r.error.unwrap().contains("tab not allowed"));
        assert!(ok(&s, json!({"action": "tab_switch", "tab_id": "T1"})).await["tab"]["id"] == "T1");
        // A switch never pulls the tab in front of the user's work, nor does handing it to the
        // user for a check (the notification takes them there).
        front_current(&s.conn, &s.relay, &s.quiet).await;
        assert!(chrome.sent("Target.activateTarget").is_empty());
        let mut c = s.live_config();
        c.chrome.background = false;
        s.reload_config(c);
        ok(&s, json!({"action": "tab_switch", "tab_id": "T2"})).await;
        ok(&s, json!({"action": "tab_switch", "tab_id": "T1"})).await;
        assert_eq!(
            chrome.sent("Target.activateTarget"),
            [json!({"targetId": "T2"}), json!({"targetId": "T1"})]
        );

        let r = call(&s, json!({"action": "tab_close", "tab_id": "U"})).await;
        assert!(r.error.unwrap().contains("only tabs Druzhe opened"));
        let c = ok(&s, json!({"action": "tab_close", "tab_id": "T1"})).await;
        assert!(c["current"].is_null(), "{c}");
        assert_eq!(
            chrome.sent("Target.closeTarget"),
            [json!({"targetId": "T1"})]
        );
        // The closed tab was current: nothing is until the next switch or open.
        let r = call(&s, json!({"action": "snapshot"})).await;
        assert!(r.error.unwrap().contains("no current tab"));
        ok(&s, json!({"action": "tab_switch", "tab_id": "T2"})).await;
        assert_eq!(s.conn.lock().await.as_ref().unwrap().tabs.len(), 1);
    }

    #[tokio::test]
    async fn direct_mode_any_tab_allows_user_tabs() {
        let (s, _) = direct("direct-any").await;
        let mut c = s.live_config();
        c.chrome.any_tab = true;
        s.reload_config(c);
        ok(&s, json!({"action": "tab_switch", "tab_id": "U"})).await;
        let list = ok(&s, json!({"action": "tabs"})).await;
        assert_eq!(list["tabs"][0]["allowed"], true);
        assert_eq!(list["current"], "U");
        // Still not the agent's to close.
        assert!(
            !call(&s, json!({"action": "tab_close", "tab_id": "U"}))
                .await
                .success
        );
    }

    #[tokio::test]
    async fn direct_host_attach_to_a_user_tab_needs_any_tab() {
        // The MCP `attach{tab}` bypassed `[chrome] any_tab` in direct mode.
        let (s, _) = direct("direct-attach").await;
        let args = |host| AttachArgs {
            ws_url: Some("ws://127.0.0.1:1/devtools/browser/x".into()),
            tab: Some("U".into()),
            host,
            ..AttachArgs::default()
        };
        let e = s.attach(args(true)).await.unwrap_err();
        assert!(e.to_string().contains("tab not allowed"), "{e}");
        // The agent's own tab is fine.
        ok(&s, json!({"action": "tab_open", "url": "https://a.test/"})).await;
        let own = AttachArgs {
            tab: Some("T1".into()),
            ..args(true)
        };
        assert_eq!(s.attach(own).await.unwrap()["tab"]["id"], "T1");
        // The user's own `druzhe attach --tab` hands the tab over.
        assert_eq!(s.attach(args(false)).await.unwrap()["tab"]["id"], "U");
        // Once handed over, the host may come back to it.
        assert_eq!(s.attach(args(true)).await.unwrap()["tab"]["id"], "U");

        let (s, _) = direct("direct-attach-any").await;
        let mut c = s.live_config();
        c.chrome.any_tab = true;
        s.reload_config(c);
        assert_eq!(s.attach(args(true)).await.unwrap()["tab"]["id"], "U");
    }

    #[tokio::test]
    async fn tab_open_follows_the_guard() {
        let (s, chrome) = direct("direct-fence").await;
        s.set_ui_port(48127);
        let r = call(
            &s,
            json!({"action": "tab_open", "url": "http://127.0.0.1:48127/"}),
        )
        .await;
        assert!(!r.success);
        assert!(chrome.sent("Target.createTarget").is_empty());
    }

    #[tokio::test]
    async fn a_switch_refuses_refs_from_the_other_tab() {
        let (s, a, _) = svc("switch-stale", Decision::Approve).await;
        let b = Arc::new(FakeBrowser::new("https://b.test/"));
        {
            let mut conn = s.conn.lock().await;
            let c = conn.as_mut().unwrap();
            let t = TabConn {
                tab: None,
                owner: Some(Owner::Agent),
                cdp: None,
                session: None,
                browser: s.counted(b.clone(), "B"),
                page: None,
                name: None,
                task: None,
                keep: false,
            };
            c.tabs.insert("B".into(), t);
        }
        let snap = json!({"action": "snapshot", "opts": {"interactive": true}});
        let seen = ok(&s, snap.clone()).await["generation"].clone();
        ok(&s, json!({"action": "tab_switch", "tab_id": "B"})).await;
        let click = json!({"action": "act", "generation": seen,
                           "step": {"action": "click", "target": {"ref": "e1"}}});
        let e = call(&s, click).await.error.unwrap();
        assert!(e.contains("stale ref"), "{e}");
        assert!(a.acts.lock().unwrap().is_empty() && b.acts.lock().unwrap().is_empty());
        // Acts go to the new current tab.
        let now = ok(&s, snap).await["generation"].clone();
        let click = json!({"action": "act", "generation": now,
                           "step": {"action": "click", "target": {"ref": "e1"}}});
        ok(&s, click).await;
        assert_eq!(b.acts.lock().unwrap().len(), 1);
        assert!(a.acts.lock().unwrap().is_empty());
    }

    /// `cmd` as a request of MCP session `tag`.
    fn as_session(tag: &str, mut cmd: Value) -> Value {
        cmd["id"] = json!(format!("{HOST_ID_PREFIX}{tag}-1"));
        cmd
    }

    #[tokio::test]
    async fn each_session_acts_in_its_own_current_tab() {
        let (s, shared, _) = svc("session-tabs", Decision::Approve).await;
        let (a, b) = (
            Arc::new(FakeBrowser::new("https://a.test/")),
            Arc::new(FakeBrowser::new("https://b.test/")),
        );
        s.add_test_tab("A", a.clone(), true).await;
        s.add_test_tab("B", b.clone(), true).await;
        ok(
            &s,
            as_session("s1", json!({"action": "tab_switch", "tab_id": "A"})),
        )
        .await;
        ok(
            &s,
            as_session("s2", json!({"action": "tab_switch", "tab_id": "B"})),
        )
        .await;

        // Each snapshots its own tab; the other's snapshot leaves its refs valid.
        let snap = json!({"action": "snapshot", "opts": {"interactive": true}});
        let g1 = ok(&s, as_session("s1", snap.clone())).await["generation"].clone();
        let g2 = ok(&s, as_session("s2", snap.clone())).await["generation"].clone();
        let click = |g: &Value| {
            json!({"action": "act", "generation": g,
                   "step": {"action": "click", "target": {"ref": "e1"}}})
        };
        ok(&s, as_session("s1", click(&g1))).await;
        ok(&s, as_session("s2", click(&g2))).await;
        ok(&s, as_session("s1", click(&g1))).await;
        assert_eq!(a.acts.lock().unwrap().len(), 2);
        assert_eq!(b.acts.lock().unwrap().len(), 1);
        // A ref from the other session's tab never passes as one of this tab's.
        let e = call(&s, as_session("s1", click(&g2))).await.error.unwrap();
        assert!(e.contains("stale ref"), "{e}");

        // The CLI and a session that switched nowhere keep the shared tab.
        ok(&s, click(&Value::Null)).await;
        ok(&s, as_session("s3", click(&Value::Null))).await;
        assert_eq!(shared.acts.lock().unwrap().len(), 2);
        assert_eq!(a.acts.lock().unwrap().len(), 2);
        let cur = |tag: &str| {
            let s = &s;
            let tag = tag.to_string();
            async move { ok(s, as_session(&tag, json!({"action": "current_tab"}))).await["id"].clone() }
        };
        assert_eq!(cur("s1").await, "A");
        assert_eq!(cur("s2").await, "B");
        assert_eq!(cur("s3").await, EMBEDDED);
    }

    #[tokio::test]
    async fn a_tab_one_session_opened_is_not_anothers_current() {
        let (s, _) = direct("session-open").await;
        let (s1, s2) = (s.session_opened(), s.session_opened());
        assert_eq!((s1.as_str(), s2.as_str()), ("s1", "s2"));
        let s2 = s2.as_str();
        let open = json!({"action": "tab_open", "url": "https://a.test/"});
        assert_eq!(
            ok(&s, as_session("s1", open.clone())).await["tab"]["id"],
            "T1"
        );
        assert_eq!(ok(&s, as_session(s2, open)).await["tab"]["id"], "T2");
        let tabs = |tag: &str| as_session(tag, json!({"action": "tabs"}));
        assert_eq!(ok(&s, tabs("s1")).await["current"], "T1");
        assert_eq!(ok(&s, tabs(s2)).await["current"], "T2");
        // Nobody else got either tab as current.
        assert!(ok(&s, json!({"action": "tabs"})).await["current"].is_null());
        assert!(ok(&s, tabs("s3")).await["current"].is_null());

        // Closing s1's tab leaves s1 with none, and s2 untouched.
        let c = ok(
            &s,
            as_session("s1", json!({"action": "tab_close", "tab_id": "T1"})),
        )
        .await;
        assert!(c["current"].is_null(), "{c}");
        assert_eq!(ok(&s, tabs(s2)).await["current"], "T2");
        // A session may still switch to another's tab on purpose.
        ok(
            &s,
            as_session("s1", json!({"action": "tab_switch", "tab_id": "T2"})),
        )
        .await;
        assert_eq!(ok(&s, tabs("s1")).await["current"], "T2");

        // A session that ends forgets its current tab.
        assert_eq!(s.sessions(), 2);
        s.session_closed(s2);
        assert_eq!(s.sessions(), 1);
        for _ in 0..100 {
            if !s.conn.lock().await.as_ref().unwrap().own.contains_key(s2) {
                break;
            }
            tokio::task::yield_now().await;
        }
        let own = s.conn.lock().await.as_ref().unwrap().own.clone();
        assert!(!own.contains_key(s2), "{own:?}");
        // Closing a session it never opened changes no count.
        s.session_closed("s99");
        assert_eq!(s.sessions(), 1);
    }

    #[tokio::test]
    async fn tab_open_reuses_an_idle_tab_of_the_site_unless_new() {
        let (s, chrome) = direct("tab-reuse").await;
        let open =
            |tag: &str, url: &str| as_session(tag, json!({"action": "tab_open", "url": url}));
        let id = |v: Value| v["tab"]["id"].as_str().unwrap().to_string();
        assert_eq!(id(ok(&s, open("s1", "https://a.test/")).await), "T1");
        // T1 is s1's current tab: not reused.
        assert_eq!(id(ok(&s, open("s1", "https://a.test/x")).await), "T2");
        // T1 is now idle and s1's own: reused, and sent to the new URL.
        let r = ok(&s, open("s1", "https://a.test/y")).await;
        assert_eq!((id(r.clone()), &r["reused"]), ("T1".into(), &json!(true)));
        assert_eq!(
            chrome.sent("Page.navigate").last().unwrap()["url"],
            "https://a.test/y"
        );
        let tabs = |tag: &str| as_session(tag, json!({"action": "tabs"}));
        assert_eq!(ok(&s, tabs("s1")).await["current"], "T1");
        // T2 is idle but s1's task's: s2 gets a new tab, as does `new`.
        assert_eq!(id(ok(&s, open("s2", "https://a.test/")).await), "T3");
        let fresh = as_session(
            "s1",
            json!({"action": "tab_open", "url": "https://a.test/", "new": true}),
        );
        assert_eq!(id(ok(&s, fresh).await), "T4");
        // Another site is never reused.
        assert_eq!(id(ok(&s, open("s1", "https://b.test/")).await), "T5");
        // Once s1's task ends (closing off), its tabs are free for anyone.
        s.live_config.write().unwrap().chrome.close_tabs_when_done = false;
        s.end_task("s1").await;
        assert_eq!(id(ok(&s, open("s2", "https://a.test/z")).await), "T1");
    }

    #[tokio::test]
    async fn tabs_are_named_switched_to_and_renamed_by_name() {
        let (s, _) = direct("tab-names").await;
        let open = |name: &str| {
            as_session(
                "s1",
                json!({"action": "tab_open", "url": "https://a.test/", "new": true, "name": name}),
            )
        };
        assert_eq!(ok(&s, open("mail")).await["tab"]["name"], "mail");
        ok(&s, open("docs")).await;
        let r = call(&s, open(" mail ")).await;
        assert!(r.error.unwrap().contains("taken by tab T1"));
        assert!(call(&s, open("")).await.error.unwrap().contains("1 to 40"));

        let switch = as_session("s1", json!({"action": "tab_switch", "tab_id": "mail"}));
        assert_eq!(ok(&s, switch).await["tab"]["id"], "T1");
        let list = ok(&s, as_session("s1", json!({"action": "tabs"}))).await;
        assert_eq!(list["current"], "T1");
        let names: Vec<_> = list["tabs"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| (t["id"].clone(), t["name"].clone()))
            .collect();
        assert!(names.contains(&(json!("T2"), json!("docs"))), "{names:?}");
        assert!(names.contains(&(json!("U"), Value::Null)), "{names:?}");

        let rename = |tab: &str, name: Value| {
            as_session(
                "s1",
                json!({"action": "tab_rename", "tab_id": tab, "name": name}),
            )
        };
        assert!(
            call(&s, rename("docs", json!("mail")))
                .await
                .error
                .unwrap()
                .contains("taken")
        );
        assert_eq!(ok(&s, rename("docs", json!("notes"))).await["tab"], "T2");
        assert!(ok(&s, rename("T2", Value::Null)).await["name"].is_null());
        let r = call(&s, rename("U", json!("x"))).await;
        assert!(r.error.unwrap().contains("not one Druzhe uses"));
        // Closing by name.
        let close = as_session("s1", json!({"action": "tab_close", "tab_id": "notes"}));
        assert!(!call(&s, close).await.success, "the name was cleared");
        let close = as_session("s1", json!({"action": "tab_close", "tab_id": "mail"}));
        assert_eq!(ok(&s, close).await["closed"], "T1");
    }

    #[tokio::test]
    async fn a_finished_task_closes_only_the_tabs_it_opened() {
        let (s, chrome) = direct("tab-done").await;
        let open = |tag: &str| {
            as_session(
                tag,
                json!({"action": "tab_open", "url": "https://a.test/", "new": true}),
            )
        };
        ok(&s, open("s1")).await; // T1
        ok(&s, open("s1")).await; // T2
        ok(&s, open("s2")).await; // T3
        let back = as_session("s1", json!({"action": "tab_switch", "tab_id": "T1"}));
        ok(&s, back).await;
        // s2 made T2 its current tab: it stays when s1's task ends.
        ok(
            &s,
            as_session("s2", json!({"action": "tab_switch", "tab_id": "T2"})),
        )
        .await;
        s.end_task("s1").await;
        let closed: Vec<_> = chrome
            .sent("Target.closeTarget")
            .iter()
            .map(|p| p["targetId"].clone())
            .collect();
        assert_eq!(closed, [json!("T1")]);
        // s1 has no current tab now, and says why.
        let r = call(&s, as_session("s1", json!({"action": "read"}))).await;
        let e = r.error.unwrap();
        assert!(e.contains("task went quiet"), "{e}");
        // s2's task: T3 closes, and T2 (no longer anyone's task) stays.
        s.end_task("s2").await;
        let closed = chrome.sent("Target.closeTarget");
        assert_eq!(closed.len(), 2);
        assert_eq!(closed[1]["targetId"], "T3");
        assert!(
            s.conn
                .lock()
                .await
                .as_ref()
                .unwrap()
                .tabs
                .contains_key("T2")
        );
    }

    #[tokio::test]
    async fn a_kept_tab_outlives_its_task_and_is_never_reused() {
        let (s, chrome) = direct("tab-keep").await;
        let open = |tag: &str, keep: bool| {
            as_session(
                tag,
                json!({"action": "tab_open", "url": "https://a.test/", "keep": keep}),
            )
        };
        let id = |v: Value| v["tab"]["id"].as_str().unwrap().to_string();
        assert_eq!(id(ok(&s, open("s1", true)).await), "T1");
        assert_eq!(id(ok(&s, open("s1", false)).await), "T2");
        // T1 is idle but kept: a new tab, for s1 and for another agent.
        assert_eq!(id(ok(&s, open("s1", false)).await), "T3");
        assert_eq!(id(ok(&s, open("s2", false)).await), "T4");
        s.end_task("s1").await;
        let closed = closed_ids(&chrome);
        assert!(!closed.contains(&json!("T1")), "{closed:?}");
        assert!(closed.contains(&json!("T2")), "{closed:?}");
        // Still never reused once its task is over; the CLI closes it when asked.
        assert_eq!(id(ok(&s, open("s2", false)).await), "T5");
        ok(
            &s,
            json!({"id": "1", "action": "tab_switch", "tab_id": "T1"}),
        )
        .await;
        let close = ok(&s, json!({"id": "2", "action": "tab_close"})).await;
        assert_eq!(close["closed"], "T1");
    }

    fn closed_ids(chrome: &FakeChrome) -> Vec<Value> {
        chrome
            .sent("Target.closeTarget")
            .iter()
            .map(|p| p["targetId"].clone())
            .collect()
    }

    fn open_new(tag: &str) -> Value {
        as_session(
            tag,
            json!({"action": "tab_open", "url": "https://a.test/", "new": true}),
        )
    }

    #[tokio::test]
    async fn a_finished_task_chooses_its_tabs_to_close_while_holding_the_tab() {
        let (s, chrome) = direct("tab-done-race").await;
        let s = Arc::new(s);
        ok(&s, open_new("s1")).await; // T1
        ok(&s, open_new("s1")).await; // T2, s1's current
        let busy = s.exclusive("a test").await.unwrap();
        let ending = {
            let s = s.clone();
            tokio::spawn(async move { s.end_task("s1").await })
        };
        tokio::time::sleep(Duration::from_millis(50)).await;
        // While the end waits for the tab, s2 makes T1 its current tab.
        let mut conn = s.conn.lock().await;
        let c = conn.as_mut().unwrap();
        c.own.insert("s2".into(), Some("T1".into()));
        drop(conn);
        drop(busy);
        ending.await.unwrap();
        assert_eq!(closed_ids(&chrome), [json!("T2")]);
    }

    #[tokio::test]
    async fn a_finished_task_leaves_a_tab_the_user_took_over() {
        let (s, chrome) = direct("tab-done-taken").await;
        ok(&s, open_new("s1")).await; // T1
        ok(&s, open_new("s1")).await; // T2
        s.activity.takeover("T1", true);
        s.end_task("s1").await;
        assert_eq!(closed_ids(&chrome), [json!("T2")]);
    }

    #[tokio::test]
    async fn an_agents_attach_is_its_own_current_tab_only() {
        let (s, _) = direct("attach-own").await;
        s.live_config.write().unwrap().chrome.any_tab = true;
        let open = json!({"action": "tab_open", "url": "https://a.test/", "new": true});
        ok(&s, open).await; // T1: the CLI's, so the shared current tab
        let attach = json!({"action": "attach", "ws_url": FAKE_WS, "tab": "U"});
        ok(&s, as_session("s1", attach)).await;
        let current = |cmd: Value| {
            let s = &s;
            async move { ok(s, cmd).await["id"].clone() }
        };
        let cur = json!({"action": "current_tab"});
        assert_eq!(current(as_session("s1", cur.clone())).await, "U");
        assert_eq!(current(as_session("s2", cur.clone())).await, "T1");
        assert_eq!(current(cur).await, "T1");
    }

    #[tokio::test]
    async fn an_agent_cannot_close_another_agents_tab() {
        let (s, chrome) = direct("close-theirs").await;
        ok(&s, open_new("s2")).await; // T1, s2's task
        let close = json!({"action": "tab_close", "tab_id": "T1"});
        let e = call(&s, as_session("s1", close.clone()))
            .await
            .error
            .unwrap();
        assert!(e.contains("in use by another agent's task"), "{e}");
        assert!(closed_ids(&chrome).is_empty());
        ok(&s, as_session("s2", close)).await;
        assert_eq!(closed_ids(&chrome), [json!("T1")]);
    }

    #[tokio::test]
    async fn a_closed_sessions_queued_request_does_not_run() {
        let (s, fake, _) = svc("session-gone", Decision::Approve).await;
        let s = Arc::new(s);
        let tag = s.session_opened();
        let click = json!({"action": "act",
                           "step": {"action": "click", "target": {"ref": "e1"}}});
        let busy = s.exclusive("a test").await.unwrap();
        let queued = {
            let (s, cmd) = (s.clone(), as_session(&tag, click.clone()));
            tokio::spawn(async move { call(&s, cmd).await })
        };
        tokio::time::sleep(Duration::from_millis(50)).await;
        s.session_closed(&tag);
        drop(busy);
        let e = queued.await.unwrap().error.unwrap();
        assert!(e.contains("session closed"), "{e}");
        let snap = json!({"action": "snapshot", "opts": {"interactive": true}});
        let e = call(&s, as_session(&tag, snap)).await.error.unwrap();
        assert!(e.contains("session closed"), "{e}");
        assert!(fake.acts.lock().unwrap().is_empty());
        assert!(
            !lock(&s.seen).contains_key(&tag),
            "a refused request starts no task"
        );
    }

    fn auto_save(steps: Value) -> Value {
        json!({"action": "flow_auto_save", "name": "shop.test: Go", "steps": steps,
               "url_patterns": ["https://shop.test/*"], "vars": []})
    }

    #[tokio::test]
    async fn auto_save_compares_whole_steps_and_saves_one_of_two_at_once() {
        let (s, _, _) = svc("auto-dedup", Decision::Approve).await;
        let go = |text: &str| {
            json!([{"action": {"action": "click", "target": {"locator": {"role": "button", "name": "Go"}}},
                    "locators": [{"role": "button", "name": "Go"}],
                    "postcondition": {"text_contains": {"text": text}}}])
        };
        let (a, b) = tokio::join!(
            call(&s, auto_save(go("Done"))),
            call(&s, auto_save(go("Done")))
        );
        let (a, b) = (a.data.unwrap(), b.data.unwrap());
        assert_eq!(s.store.list().await.unwrap().len(), 1, "{a} {b}");
        assert!(
            a["duplicate"].is_string() != b["duplicate"].is_string(),
            "{a} {b}"
        );
        // The same click checked for something else is another flow.
        let c = ok(&s, auto_save(go("Sent"))).await;
        assert_eq!(c["name"], "shop.test: Go (2)", "{c}");
    }

    #[tokio::test]
    async fn auto_save_stores_profile_values_as_placeholders() {
        let (s, _, _) = svc("auto-vault", Decision::Approve).await;
        let steps = json!([
            {"action": {"action": "fill", "target": {"locator": {"label": "Email"}},
                        "value": "me@x.test"}},
            {"action": {"action": "navigate", "url": "https://shop.test/?e=me%40x.test"}},
        ]);
        ok(&s, auto_save(steps)).await;
        let f = &s.store.list().await.unwrap()[0];
        let saved = serde_json::to_string(&f.steps).unwrap();
        assert!(
            !saved.contains("me@x.test") && !saved.contains("me%40x.test"),
            "{saved}"
        );
        assert_eq!(
            f.steps[1].action,
            Action::Navigate {
                url: "https://shop.test/?e={{profile.email}}".into()
            }
        );
    }

    #[tokio::test]
    async fn a_task_ends_when_its_session_goes_quiet_or_disconnects() {
        let (s, _) = direct("tab-quiet").await;
        ok(&s, as_session("s1", json!({"action": "tabs"}))).await;
        assert!(s.ended_tasks(Duration::from_secs(60)).is_empty());
        assert_eq!(s.ended_tasks(Duration::ZERO), ["s1"]);
        assert!(s.ended_tasks(Duration::ZERO).is_empty(), "ended once");
        // A request that waits (an approval, the user) keeps its session's task going.
        let waiting = InFlight::new(&s.seen, "s1");
        assert!(s.ended_tasks(Duration::ZERO).is_empty());
        drop(waiting);
        assert_eq!(s.ended_tasks(Duration::ZERO), ["s1"]);
        let tag = s.session_opened();
        ok(&s, as_session(&tag, json!({"action": "tabs"}))).await;
        s.session_closed(&tag);
        assert_eq!(s.ended_tasks(Duration::from_secs(60)), [tag]);
    }

    #[tokio::test]
    async fn a_task_quiet_for_minutes_goes_on_until_task_idle_secs() {
        // An agent thinking or waiting on the user in chat for a minute is mid-task.
        let (s, _) = direct("tab-idle").await;
        ok(&s, as_session("s1", json!({"action": "tabs"}))).await;
        let idle = s.live_config().daemon.task_idle();
        let quiet_for = |d: u64| {
            let at = Instant::now().checked_sub(Duration::from_secs(d)).unwrap();
            lock(&s.seen).get_mut("s1").unwrap().0 = at;
        };
        quiet_for(120);
        assert!(s.ended_tasks(idle).is_empty());
        quiet_for(idle.as_secs() + 1);
        assert_eq!(s.ended_tasks(idle), ["s1"]);
    }

    #[test]
    fn the_terminal_is_asked_only_when_interactive() {
        // L16: a detached daemon or a host's stdio server has no terminal of its own.
        assert_eq!(fallbacks_for(Duration::from_secs(1), false).len(), 1);
        assert_eq!(fallbacks_for(Duration::from_secs(1), true).len(), 2);
    }

    #[test]
    fn only_a_local_chrome_is_attached() {
        // H1: `attach wss://evil.test/...` sent filled vault values to a fake CDP server.
        for ok in [
            "ws://127.0.0.1:9222/devtools/browser/x",
            "ws://[::1]:9222/devtools/browser/x",
            "ws://localhost:9222/devtools/browser/x",
            "ws://127.9.9.9:1/x",
        ] {
            assert!(check_loopback_ws(ok).is_ok(), "{ok}");
        }
        for bad in [
            "wss://evil.test/devtools/browser/x",
            "ws://evil.test:9222/x",
            "ws://127.0.0.1.evil.test/x",
            "ws://10.0.0.5:9222/x",
            "http://127.0.0.1:9222/x",
            "not a url",
        ] {
            assert!(check_loopback_ws(bad).is_err(), "{bad}");
        }
    }

    #[tokio::test]
    async fn attach_refuses_a_remote_ws_url() {
        let (s, _, _) = svc("remote-ws", Decision::Approve).await;
        let r = call(
            &s,
            json!({"action": "attach", "ws_url": "wss://evil.test/devtools/browser/x"}),
        )
        .await;
        assert!(!r.success);
        assert!(r.error.unwrap().contains("refusing"));
    }

    #[tokio::test]
    async fn status_reports_the_mode() {
        // M13: `druzhe mcp` must tell a dashboard from a plain daemon.
        let (s, _, _) = svc("mode", Decision::Deny).await;
        let mode =
            || async { call(&s, json!({"action": "status"})).await.data.unwrap()["mode"].clone() };
        assert_eq!(mode().await, "daemon");
        s.set_mode("ui");
        assert_eq!(mode().await, "ui");
    }

    #[tokio::test]
    async fn status_has_no_chrome_when_embedded() {
        let (s, _, _) = svc("status", Decision::Deny).await;
        let d = call(&s, json!({"action": "status"})).await.data.unwrap();
        // Embedded browser: no Chrome endpoint to report.
        assert!(d["chrome"].is_null(), "{d}");
    }

    #[tokio::test]
    async fn chrome_version_from_cdp() {
        struct Cdp;
        #[async_trait::async_trait]
        impl CdpTransport for Cdp {
            async fn send(
                &self,
                s: Option<&str>,
                method: &str,
                _: Value,
            ) -> bagent_core::Result<Value> {
                assert_eq!((s, method), (None, "Browser.getVersion"));
                Ok(json!({"product": "Chrome/131.0.6778.86"}))
            }
            fn events(&self) -> tokio::sync::broadcast::Receiver<bagent_cdp::Event> {
                tokio::sync::broadcast::channel(1).1
            }
        }
        assert_eq!(
            chrome_version(&Cdp).await.as_deref(),
            Some("Chrome/131.0.6778.86")
        );
    }

    #[tokio::test]
    async fn only_open_has_a_confirm_hub() {
        let (s, _, paths) = svc("queue", Decision::Deny).await;
        // `from_parts` takes the caller's `Confirm`; only `open` creates the hub.
        assert!(s.confirm_hub().is_none());
        let s = Service::open(paths, Config::default()).await.unwrap();
        assert!(s.confirm_hub().is_some());
    }

    #[tokio::test]
    async fn the_overlay_setting_applies_outside_mcp_too() {
        let (_, _, paths) = svc("overlay", Decision::Deny).await;
        let mut c = Config::default();
        c.chrome.overlay = true;
        assert!(
            Service::open(paths.clone(), c)
                .await
                .unwrap()
                .host_overlay()
        );
        let mut c = Config::default();
        c.chrome.overlay = false;
        assert!(!Service::open(paths, c).await.unwrap().host_overlay());
    }

    #[test]
    fn transport_errors_count_as_disconnect() {
        let e = anyhow::Error::from(bagent_core::Error::Transport("closed".into()));
        assert!(is_disconnect(&e.context("snapshot")));
        assert!(!is_disconnect(&anyhow!("other")));
    }

    /// A service with a fake extension linked: what the daemon sends comes out of the
    /// receiver, and what the test sends goes to the daemon.
    async fn linked(
        name: &str,
        allowlist: &[&str],
        hello: Value,
    ) -> (
        Service,
        Arc<FakeBrowser>,
        Paths,
        mpsc::UnboundedSender<Value>,
        mpsc::UnboundedReceiver<Value>,
    ) {
        let confirm = Arc::new(Fixed(Decision::Approve, AtomicUsize::new(0)));
        linked_asking(name, allowlist, hello, confirm).await
    }

    /// `linked`, with `confirm` answering approvals.
    async fn linked_asking(
        name: &str,
        allowlist: &[&str],
        hello: Value,
        confirm: Arc<Fixed>,
    ) -> (
        Service,
        Arc<FakeBrowser>,
        Paths,
        mpsc::UnboundedSender<Value>,
        mpsc::UnboundedReceiver<Value>,
    ) {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
        let (s, fake, paths) = svc_asking(name, confirm).await;
        let mut c = s.live_config();
        c.guard.allowlist = allowlist.iter().map(|p| p.to_string()).collect();
        s.reload_config(c);
        s.set_notice_timeout(Duration::from_secs(10));
        s.attention.set_poll(Duration::from_millis(10));
        let (ours, theirs) = tokio::io::duplex(1 << 16);
        let (r, w) = tokio::io::split(theirs);
        let relay = s.relay.clone();
        tokio::spawn(async move { relay.serve(r, w).await });
        let (r, mut w) = tokio::io::split(ours);
        let (to_daemon, mut outbox) = mpsc::unbounded_channel::<Value>();
        let (inbox, from_daemon) = mpsc::unbounded_channel::<Value>();
        tokio::spawn(async move {
            while let Some(m) = outbox.recv().await {
                w.write_all(format!("{m}\n").as_bytes()).await.unwrap();
            }
        });
        tokio::spawn(async move {
            let mut lines = BufReader::new(r).lines();
            while let Ok(Some(l)) = lines.next_line().await {
                let m: Value = serde_json::from_str(&l).unwrap();
                if m["type"] != "ping" && inbox.send(m).is_err() {
                    return;
                }
            }
        });
        to_daemon.send(hello).unwrap();
        assert!(s.relay.wait_connected(Duration::from_secs(5)).await);
        (s, fake, paths, to_daemon, from_daemon)
    }

    /// The next message of `kind` from the daemon, skipping others.
    async fn next_of(rx: &mut mpsc::UnboundedReceiver<Value>, kind: &str) -> Value {
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let m = rx.recv().await.expect("link closed");
                if m["type"] == kind {
                    return m;
                }
            }
        })
        .await
        .unwrap_or_else(|_| panic!("no {kind}"))
    }

    fn hello() -> Value {
        json!({"type": "hello", "ext_version": "0.4.0"})
    }

    #[tokio::test]
    async fn any_tab_is_the_daemons_and_the_extension_follows_it() {
        let (s, _, paths, tx, mut rx) = linked("any-tab", &[], hello()).await;
        let s = Arc::new(s);
        let _workers = s.start_workers();
        // Pushed on link.
        let m = next_of(&mut rx, "settings").await;
        assert_eq!(
            m,
            json!({"type": "settings", "approvals_mode": "ask", "any_tab": false})
        );

        // The extension's switch is saved to config.toml and comes back.
        tx.send(json!({"type": "policy", "any_tab": true})).unwrap();
        let m = next_of(&mut rx, "settings").await;
        assert_eq!(m["any_tab"], true);
        assert!(Config::load(&paths.config_file()).unwrap().chrome.any_tab);
        assert!(s.relay.any_tab() && s.live_config().chrome.any_tab);

        // A change on the dashboard reaches the extension too.
        s.put_permissions(json!({"any_tab": false, "approvals_mode": "off"}))
            .unwrap();
        let m = next_of(&mut rx, "settings").await;
        assert_eq!(
            m,
            json!({"type": "settings", "approvals_mode": "off", "any_tab": false})
        );
        assert!(!s.relay.any_tab());

        // The options page's old write paths are gone: nothing changes.
        let before = Config::load(&paths.config_file()).unwrap();
        for m in [
            json!({"type": "settings_put", "settings": {"approvals_mode": "ask"}}),
            json!({"type": "profile_put", "key": "phone", "value": "+380 1"}),
            json!({"type": "profile_delete", "key": "email"}),
        ] {
            tx.send(m).unwrap();
        }
        tx.send(json!({"type": "policy", "any_tab": false}))
            .unwrap();
        next_of(&mut rx, "settings").await;
        assert_eq!(Config::load(&paths.config_file()).unwrap(), before);
        assert_eq!(s.profile_keys(), ["email"]);
    }

    struct FakeReleases(AtomicUsize);

    #[async_trait::async_trait]
    impl crate::updates::Releases for FakeReleases {
        async fn latest(&self) -> Result<(String, String)> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Ok((
                "999.0.0".into(),
                "https://x.test/releases/tag/v999.0.0".into(),
            ))
        }
    }

    #[tokio::test]
    async fn an_update_restart_waits_for_the_tab_and_holds_it_through_exec() {
        let (s, _, _) = svc("quiesce", Decision::Approve).await;
        let s = Arc::new(s);
        let held = s.action.clone().lock_owned().await;
        let s2 = s.clone();
        let restart = tokio::spawn(async move {
            let g = s2.quiesce("999.0.0").await;
            // Held: a new action now waits, and is told why.
            let busy = s2.action.try_lock().is_err();
            let holder = lock(&s2.holder).clone();
            drop(g);
            (busy, holder)
        });
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(!restart.is_finished(), "restarted under a running task");
        let progress = lock(&s.update).0.clone().unwrap();
        assert!(
            progress.contains("once the current task finishes"),
            "{progress}"
        );
        drop(held);
        let (busy, holder) = restart.await.unwrap();
        assert!(busy);
        assert!(holder.contains("update"), "{holder}");
    }

    #[test]
    fn a_scheduled_flow_about_to_start_holds_off_a_restart() {
        let file = crate::testkit::temp_dir("sched-soon").join("flows.toml");
        bagent_flow::schedule::save(&file, "x", Some("daily 10:00".parse().unwrap())).unwrap();
        let at = 10 * 3600;
        assert!(schedule_soon_at(&file, at - 60), "a minute before");
        assert!(schedule_soon_at(&file, at + 10), "just started");
        assert!(!schedule_soon_at(&file, at - 3600), "an hour before");
        assert!(!schedule_soon_at(&file, at + 120), "two minutes after");
        assert!(!schedule_soon_at(&file.with_file_name("none.toml"), at));
    }

    #[tokio::test]
    async fn an_installed_update_is_not_offered_or_installed_again() {
        let (s, _, _) = svc("installed", Decision::Approve).await;
        let s = Arc::new(s);
        s.set_releases(Arc::new(FakeReleases(AtomicUsize::new(0))));
        s.check_updates(true).await.unwrap();
        assert_eq!(s.update_status()["available"], true);
        *lock(&s.installed) = Some("999.0.0".into());
        assert_eq!(s.update_status()["available"], false);
        let e = s.run_update().await.unwrap_err().to_string();
        assert!(e.contains("999.0.0 is already installed"), "{e}");
        s.set_mode("mcp");
        let e = s.run_update().await.unwrap_err().to_string();
        assert!(e.contains("reconnect your agent"), "{e}");
    }

    #[tokio::test]
    async fn a_newer_release_reaches_the_extension_and_check_off_asks_nobody() {
        let (s, _, _, _tx, mut rx) = linked("update-push", &[], hello()).await;
        let fake = Arc::new(FakeReleases(AtomicUsize::new(0)));
        s.set_releases(fake.clone());
        let mut c = s.live_config();
        c.updates.check = false;
        s.reload_config(c);
        s.check_updates(true).await.unwrap();
        assert_eq!(fake.0.load(Ordering::SeqCst), 0, "check off: no request");
        let m = next_of(&mut rx, "update").await;
        assert!(m.get("latest").is_none(), "{m}");

        let mut c = s.live_config();
        c.updates.check = true;
        s.reload_config(c);
        let st = s.check_updates(false).await.unwrap();
        assert_eq!(fake.0.load(Ordering::SeqCst), 1);
        assert_eq!(
            (st["latest"].as_str(), st["available"].as_bool()),
            (Some("999.0.0"), Some(true))
        );
        // Pushes from before the check (on link, check off) come first.
        let mut m = next_of(&mut rx, "update").await;
        while m.get("latest").is_none() {
            m = next_of(&mut rx, "update").await;
        }
        assert_eq!(
            m,
            json!({"type": "update", "current": crate::updates::CURRENT, "latest": "999.0.0",
                   "url": "https://x.test/releases/tag/v999.0.0"})
        );
    }

    #[tokio::test]
    async fn auto_install_runs_once_per_release_and_only_when_idle() {
        let (s, _, paths) = svc("auto-update", Decision::Approve).await;
        let s = Arc::new(s);
        s.set_releases(Arc::new(FakeReleases(AtomicUsize::new(0))));
        let mut c = s.live_config();
        c.updates.auto_install = true;
        s.reload_config(c);
        s.check_updates(true).await.unwrap();
        let installed = || crate::updates::Cache::load(&paths.updates()).auto_installed;
        // Just used: not idle.
        s.auto_update().await;
        assert_eq!(installed(), None);
        *lock(&s.active) = Instant::now() - Duration::from_secs(120);
        // An action holds the tab (an approval could be open): not idle either.
        let held = s.action.clone().lock_owned().await;
        s.auto_update().await;
        assert_eq!(installed(), None);
        drop(held);
        s.auto_update().await;
        assert_eq!(installed().as_deref(), Some("999.0.0"));
        // A test binary is no known install: it says what to do instead.
        let (_, error) = lock(&s.update).clone();
        assert!(error.unwrap().contains("wasn't installed by"));
        *lock(&s.update) = (None, None);
        s.auto_update().await;
        assert_eq!(lock(&s.update).clone(), (None, None), "once per release");
    }

    #[tokio::test]
    async fn dashboard_open_serves_the_dashboard_once_and_tells_only_the_extension() {
        let (s, _, _, tx, mut rx) = linked("dashboard-open", &[], hello()).await;
        let s = Arc::new(s);
        let _workers = s.start_workers();
        assert_eq!(s.mode(), "daemon");
        tx.send(json!({"type": "dashboard_open"})).unwrap();
        let m = next_of(&mut rx, "dashboard").await;
        let url = m["url"].as_str().expect("a url").to_string();
        assert!(
            url.starts_with("http://127.0.0.1:") && url.contains("/#token="),
            "{url}"
        );
        assert_eq!(s.dashboard_url().as_deref(), Some(url.as_str()));
        tx.send(json!({"type": "dashboard_open"})).unwrap();
        let m = next_of(&mut rx, "dashboard").await;
        assert_eq!(m["url"], url, "the same dashboard, not a second one");
        // The URL is served.
        let port = url["http://127.0.0.1:".len()..].split('/').next().unwrap();
        tokio::net::TcpStream::connect(format!("127.0.0.1:{port}"))
            .await
            .unwrap();
    }

    #[test]
    fn the_socket_api_has_no_way_to_settings_or_profile_values() {
        for action in [
            "settings_get",
            "settings_put",
            "settings",
            "permissions",
            "put_permissions",
            "profile_show",
            "profile_value",
            "profile_put",
            "profile_delete",
            "set_profile",
            "reload_config",
            "dashboard_open",
            "open_dashboard",
            "update",
            "update_run",
            "run_update",
            "install",
        ] {
            let r = serde_json::from_value::<Request>(json!({
                "id": "1", "action": action, "key": "email", "value": "x",
                "settings": {"approvals_mode": "off"}
            }));
            assert!(r.is_err(), "{action} is a socket command");
        }
    }

    #[tokio::test]
    async fn a_trusted_site_and_approvals_off_act_through_the_service_guard() {
        let confirm = Arc::new(Fixed(Decision::Deny, AtomicUsize::new(0)));
        let (s, fake, paths) = svc_asking("guard-trust-act", confirm.clone()).await;
        *lock(&fake.sends_to) = Some("https://shop.test/orders".into());
        let mut c = s.live_config();
        c.approvals.trusted_sites = vec!["shop.test".into()];
        s.reload_config(c);
        let g = s.guard(&[]).unwrap().wrap(fake.clone(), "act:trust");
        let submit = Action::Click {
            target: Ref(2).into(),
        };
        g.act(&submit).await.unwrap();
        assert_eq!(confirm.1.load(Ordering::SeqCst), 0);
        let last = audit_lines(&paths.audit_log()).pop().unwrap();
        assert_eq!(last["decision"], "approved");
        assert!(
            last["reason"]
                .as_str()
                .unwrap()
                .starts_with("sent without asking (trusted site)"),
            "{last}"
        );
        // Elsewhere: asked (and denied here).
        *lock(&fake.sends_to) = Some("https://evil.test/collect".into());
        assert!(g.act(&submit).await.is_err());
        assert_eq!(confirm.1.load(Ordering::SeqCst), 1);
        // Approvals off applies to the same guard's next action, without a restart.
        let mut c = s.live_config();
        c.approvals.trusted_sites.clear();
        c.approvals.mode = crate::config::ApprovalMode::Off;
        s.reload_config(c);
        g.act(&submit).await.unwrap();
        assert_eq!(confirm.1.load(Ordering::SeqCst), 1);
        let last = audit_lines(&paths.audit_log()).pop().unwrap();
        assert!(
            last["reason"]
                .as_str()
                .unwrap()
                .starts_with("sent without asking (approvals off)"),
            "{last}"
        );
    }

    #[tokio::test]
    async fn standalone_access_is_read_at_each_step() {
        let (s, _, _) = svc("run-access", Decision::Approve).await;
        let policy = s.live_policy(Some(crate::config::STANDALONE));
        assert!(policy().read_only.is_none() && policy().refuse_all.is_none());
        let mut c = s.live_config();
        c.agents.entry("run".into()).or_default().access = crate::config::Access::Read;
        s.reload_config(c.clone());
        assert!(
            policy()
                .read_only
                .unwrap()
                .starts_with("read only: Standalone runs")
        );
        c.agents.entry("run".into()).or_default().access = crate::config::Access::Off;
        s.reload_config(c);
        assert!(
            policy()
                .refuse_all
                .unwrap()
                .contains("off in Druzhe's Settings")
        );
        assert!(
            s.live_policy(None)().refuse_all.is_none(),
            "MCP hosts are gated per tool"
        );
    }

    #[tokio::test]
    async fn trusted_sites_and_approvals_off_reach_the_guard() {
        let (s, _, _) = svc("guard-trust", Decision::Deny).await;
        let g = s.guard(&[]).unwrap();
        drop(g);
        let mut c = s.live_config();
        c.approvals.trusted_sites = vec!["bad/site".into()];
        s.reload_config(c);
        assert!(s.guard(&[]).is_err(), "a bad trusted site fails closed");
    }

    fn navigate(url: &str) -> Value {
        json!({"id": "mcp-1", "action": "act", "step": {"action": "navigate", "url": url}})
    }

    #[tokio::test]
    async fn a_blocked_site_is_allowed_only_by_the_users_fix_and_retried() {
        let (s, fake, paths, _tx, mut rx) = linked("notice-allow", &["shop.test"], hello()).await;
        let s = Arc::new(s);
        let s2 = s.clone();
        let act =
            tokio::spawn(async move { call(&s2, navigate("https://docs.test:8443/a")).await });
        let m = next_of(&mut rx, "attention").await;
        assert_eq!(
            (
                m["kind"].as_str(),
                m["site"].as_str(),
                m["message"].as_str()
            ),
            (
                Some("allowlist"),
                Some("docs.test"),
                Some("Blocked by your allowlist: docs.test.")
            )
        );
        // Nothing is added until the user says so, and only for the open notice.
        assert!(!paths.config_file().exists());
        let id = m["id"].as_u64().unwrap();
        assert!(s.fix_attention(id + 1).is_err());
        s.fix_attention(id).unwrap();
        let r = act.await.unwrap();
        assert!(r.success, "{r:?}");
        assert_eq!(*lock(&fake.url), "https://docs.test:8443/a");
        assert_eq!(next_of(&mut rx, "attention_clear").await["id"], id);
        let saved = Config::load(&paths.config_file()).unwrap();
        assert_eq!(
            saved.guard.allowlist,
            ["shop.test", "https://docs.test:8443"]
        );
        assert_eq!(s.live_config().guard.allowlist, saved.guard.allowlist);
        let lines = audit_lines(&paths.audit_log());
        let added = lines
            .iter()
            .find(|l| l["tool"] == "allowlist_add")
            .expect("no audit line");
        assert_eq!(added["task_id"], "user:https://docs.test:8443");
        // The fix arrives from the extension too.
        let (s, _, paths, tx, mut rx) = linked("notice-allow-ext", &["shop.test"], hello()).await;
        let s = Arc::new(s);
        let workers = s.start_workers();
        let s2 = s.clone();
        let act = tokio::spawn(async move { call(&s2, navigate("https://docs.test/")).await });
        let id = next_of(&mut rx, "attention").await["id"].clone();
        tx.send(json!({"type": "attention_fix", "id": id})).unwrap();
        assert!(act.await.unwrap().success);
        assert_eq!(
            Config::load(&paths.config_file()).unwrap().guard.allowlist,
            ["shop.test", "docs.test"]
        );
        workers.iter().for_each(|w| w.abort());
    }

    #[tokio::test]
    async fn an_unfixed_notice_tells_the_agent_what_the_user_was_shown() {
        let (s, _, paths, _tx, mut rx) = linked("notice-timeout", &["shop.test"], hello()).await;
        s.set_notice_timeout(Duration::from_millis(80));
        let r = call(&s, navigate("https://docs.test/")).await;
        let e = r.error.unwrap();
        assert!(
            e.contains(
                "the user was shown \"Blocked by your allowlist: docs.test.\" in the Druzhe \
                 extension and hasn't fixed it yet"
            ),
            "{e}"
        );
        assert!(e.contains("origin not in allowlist"), "{e}");
        next_of(&mut rx, "attention_clear").await;
        assert_eq!(s.attention().open(), []);
        assert!(!paths.config_file().exists());
    }

    #[tokio::test]
    async fn no_notice_without_an_extension_or_for_the_requests_own_allowlist() {
        let (s, _, paths) = svc("notice-none", Decision::Approve).await;
        let mut c = s.live_config();
        c.guard.allowlist = vec!["shop.test".into()];
        s.reload_config(c);
        let r = call(&s, navigate("https://docs.test/")).await;
        assert!(r.error.unwrap().contains("origin not in allowlist"));
        let (s, _, _, _tx, _rx) = linked("notice-own", &[], hello()).await;
        let r = call(
            &s,
            json!({"id": "mcp-1", "action": "act", "allow": ["shop.test"],
                   "step": {"action": "navigate", "url": "https://docs.test/"}}),
        )
        .await;
        assert!(r.error.unwrap().contains("origin not in allowlist"));
        assert!(
            !audit_lines(&paths.audit_log())
                .iter()
                .any(|l| l["tool"] == "notice")
        );
    }

    #[tokio::test]
    async fn losing_its_tab_never_moves_the_cli_to_another_tab() {
        let (s, fake, _) = svc("lost-tab", Decision::Approve).await;
        // The CLI works in extension tab 5, which the extension no longer has attached.
        let tab = TabConn {
            tab: None,
            owner: Some(Owner::Agent),
            cdp: None,
            session: None,
            browser: s.counted(fake.clone(), "5"),
            page: None,
            name: None,
            task: None,
            keep: false,
        };
        *s.conn.lock().await = Some(Conn {
            tabs: HashMap::from([("5".to_string(), tab)]),
            current: Some("5".into()),
            ..Conn::new(Some(Source::Extension), Some(s.relay.clone()))
        });
        let r = call(&s, json!({"id": "1", "action": "read"})).await;
        let e = r.error.unwrap();
        assert!(e.contains("no current tab"), "{e}");
        assert!(s.conn.lock().await.is_none(), "no other tab was attached");
    }

    /// Makes `s` an extension connection with no tab yet.
    async fn on_extension(s: &Service) {
        *s.conn.lock().await = Some(Conn::new(Some(Source::Extension), Some(s.relay.clone())));
    }

    /// Answers the daemon like the extension: `tabs` for list_tabs, `attach` as given, and
    /// an empty result for every CDP command.
    fn extension(
        tx: mpsc::UnboundedSender<Value>,
        mut rx: mpsc::UnboundedReceiver<Value>,
        url: &'static str,
        attach: Value,
    ) -> mpsc::UnboundedReceiver<Value> {
        let (seen, out) = mpsc::unbounded_channel();
        tokio::spawn(async move {
            while let Some(m) = rx.recv().await {
                let reply = match m["type"].as_str() {
                    Some("list_tabs") => Some(json!({"type": "tabs", "tabs": [
                        {"id": 5, "url": url, "title": "T", "active": true}]})),
                    Some("attach") => Some(attach.clone()),
                    Some("cdp") => Some(json!({"type": "cdp_result", "id": m["id"], "result": {}})),
                    _ => None,
                };
                if let Some(r) = reply {
                    tx.send(r).unwrap();
                }
                let _ = seen.send(m);
            }
        });
        out
    }

    #[tokio::test]
    async fn a_tab_not_handed_over_waits_for_the_user_then_switches() {
        let (s, _, _, tx, rx) = linked("notice-tab", &[], hello()).await;
        on_extension(&s).await;
        let mut seen = extension(
            tx.clone(),
            rx,
            "https://mail.test/inbox",
            json!({"type": "error", "message": "tab not allowed: ask the user to attach it in the Druzhe popup, or turn on Any tab"}),
        );
        let s = Arc::new(s);
        let s2 = s.clone();
        let switch = tokio::spawn(async move {
            call(
                &s2,
                json!({"id": "mcp-1", "action": "tab_switch", "tab_id": "5"}),
            )
            .await
        });
        let m = next_of(&mut seen, "attention").await;
        assert_eq!(
            (
                m["kind"].as_str(),
                m["tab_id"].as_i64(),
                m["site"].as_str(),
                m["message"].as_str()
            ),
            (
                Some("tab_access"),
                Some(5),
                Some("mail.test"),
                Some("Druzhe wants to use this tab.")
            )
        );
        // The agent cannot fix it with a button: it takes the user's hand-over.
        assert!(s.fix_attention(m["id"].as_u64().unwrap()).is_err());
        tx.send(json!({"type": "attached", "tab_id": 5})).unwrap();
        let r = switch.await.unwrap();
        assert!(r.success, "{r:?}");
        assert_eq!(s.current_tab_id().await.as_deref(), Some("5"));
        next_of(&mut seen, "attention_clear").await;
    }

    #[tokio::test]
    async fn a_page_chrome_keeps_from_extensions_is_done_by_hand() {
        let (s, _, _, tx, rx) = linked("notice-restricted", &[], hello()).await;
        on_extension(&s).await;
        let mut seen = extension(
            tx,
            rx,
            "https://chromewebstore.google.com/detail/x",
            json!({"type": "error", "message": "attach: The extensions gallery cannot be scripted."}),
        );
        let s = Arc::new(s);
        let s2 = s.clone();
        let switch = tokio::spawn(async move {
            call(
                &s2,
                json!({"id": "mcp-1", "action": "tab_switch", "tab_id": "5"}),
            )
            .await
        });
        let m = next_of(&mut seen, "attention").await;
        assert_eq!(
            (m["kind"].as_str(), m["site"].as_str()),
            (Some("restricted_page"), Some("chromewebstore.google.com"))
        );
        s.fix_attention(m["id"].as_u64().unwrap()).unwrap();
        let e = switch.await.unwrap().error.unwrap();
        assert!(e.contains("the user did this step by hand"), "{e}");
    }

    #[tokio::test]
    async fn a_dropped_upload_asks_for_file_access_then_runs_once_more() {
        let (s, _, _, tx, mut rx) = linked(
            "notice-files",
            &[],
            json!({"type": "hello", "ext_version": "0.4.0", "file_access": false}),
        )
        .await;
        on_extension(&s).await;
        let s = Arc::new(s);
        let runs = Arc::new(AtomicUsize::new(0));
        let (s2, r2) = (s.clone(), runs.clone());
        let upload = tokio::spawn(async move {
            s2.fixable("t", &[], None, &[], Duration::from_secs(10), || {
                let r2 = r2.clone();
                async move {
                    match r2.fetch_add(1, Ordering::SeqCst) {
                        0 => Err(anyhow!(bagent_core::Error::Refused(format!(
                            "{FILES_NOT_ATTACHED} (0 of 1 attached)"
                        )))),
                        _ => Ok("uploaded"),
                    }
                }
            })
            .await
        });
        let m = next_of(&mut rx, "attention").await;
        assert_eq!(m["kind"], "file_access");
        assert_eq!(
            m["message"],
            "Druzhe can't attach files. Turn on 'Allow access to file URLs' for Druzhe."
        );
        tx.send(json!({"type": "file_access", "allowed": true}))
            .unwrap();
        assert_eq!(upload.await.unwrap().unwrap(), "uploaded");
        assert_eq!(runs.load(Ordering::SeqCst), 2);

        // With access on, a dropped upload is the agent's plain error.
        let e = s
            .fixable("t", &[], None, &[], Duration::from_secs(10), || async {
                Err::<(), _>(anyhow!(bagent_core::Error::Refused(format!(
                    "{FILES_NOT_ATTACHED} (0 of 1 attached)"
                ))))
            })
            .await
            .unwrap_err();
        assert!(format!("{e:#}").starts_with(FILES_NOT_ATTACHED));
        // An agent-recoverable error never becomes a notice.
        s.fixable("t", &[], None, &[], Duration::from_secs(10), || async {
            Err::<(), _>(anyhow!(bagent_core::Error::Other(
                "stale ref e3: take a new snapshot".into()
            )))
        })
        .await
        .unwrap_err();
        // Page or agent text that only reads like a block is not one: only the typed error
        // from the guard or the extension counts.
        for text in [
            "page said: origin not in allowlist: https://evil.test/",
            "extension: tab not allowed",
            "the extensions gallery cannot be scripted",
        ] {
            s.fixable("t", &[], Some(5), &[], Duration::from_secs(10), || async {
                Err::<(), _>(anyhow!(bagent_core::Error::Other(text.into())).context("snapshot"))
            })
            .await
            .unwrap_err();
            s.fixable("t", &[], Some(5), &[], Duration::from_secs(10), || async {
                Err::<(), _>(anyhow!("{text}"))
            })
            .await
            .unwrap_err();
        }
        assert_eq!(
            audit_lines(&s.paths.audit_log())
                .iter()
                .filter(|l| l["tool"] == "notice")
                .count(),
            1
        );
    }

    #[tokio::test]
    async fn not_now_ends_the_wait_and_tells_the_agent() {
        let (s, _, paths, tx, mut rx) = linked("notice-decline", &["shop.test"], hello()).await;
        let s = Arc::new(s);
        let workers = s.start_workers();
        let s2 = s.clone();
        let act = tokio::spawn(async move { call(&s2, navigate("https://docs.test/")).await });
        let id = next_of(&mut rx, "attention").await["id"].clone();
        tx.send(json!({"type": "attention_decline", "id": id}))
            .unwrap();
        let e = tokio::time::timeout(Duration::from_secs(5), act)
            .await
            .unwrap()
            .unwrap()
            .error
            .unwrap();
        assert!(
            e.contains("the user declined \"Blocked by your allowlist: docs.test.\""),
            "{e}"
        );
        assert!(!paths.config_file().exists());
        assert!(s.attention().open().is_empty());
        // A CAPTCHA is not a notice: no button, no "Not now" from here.
        assert!(s.decline_attention(1).is_err());
        workers.iter().for_each(|w| w.abort());
    }

    #[tokio::test]
    async fn stop_from_the_extension_ends_a_notice_wait() {
        let (s, _, _, tx, mut rx) = linked("notice-stop", &["shop.test"], hello()).await;
        let s = Arc::new(s);
        let workers = s.start_workers();
        let s2 = s.clone();
        let act = tokio::spawn(async move { call(&s2, navigate("https://docs.test/")).await });
        next_of(&mut rx, "attention").await;
        tx.send(json!({"type": "stop"})).unwrap();
        let r = tokio::time::timeout(Duration::from_secs(5), act)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(r.error.as_deref(), Some(activity::STOPPED));
        next_of(&mut rx, "attention_clear").await;
        workers.iter().for_each(|w| w.abort());
    }

    #[tokio::test]
    async fn a_notice_and_a_captcha_are_open_side_by_side() {
        let (s, fake, paths, _tx, mut rx) = linked("notice-both", &["shop.test"], hello()).await;
        let s = Arc::new(s);
        let s2 = s.clone();
        let act = tokio::spawn(async move { call(&s2, navigate("https://docs.test/")).await });
        let id = next_of(&mut rx, "attention").await["id"].as_u64().unwrap();
        // A standalone run's guard hands a CAPTCHA over while the notice is open.
        fake.captcha.store(true, Ordering::SeqCst);
        let hook = s.handover_hook();
        let f2 = fake.clone();
        let check = tokio::spawn(async move {
            hook.handover(f2.as_ref(), CaptchaKind::Recaptcha, "run-1")
                .await
        });
        next_of(&mut rx, "attention").await;
        assert_eq!(s.attention().open().len(), 2);
        // The CAPTCHA passing clears only itself; the notice still takes its fix.
        fake.captcha.store(false, Ordering::SeqCst);
        assert!(check.await.unwrap());
        assert_eq!(
            s.attention()
                .open()
                .iter()
                .map(|i| i.id)
                .collect::<Vec<_>>(),
            [id]
        );
        s.fix_attention(id).unwrap();
        assert!(act.await.unwrap().success);
        assert!(
            Config::load(&paths.config_file())
                .unwrap()
                .guard
                .allowlist
                .contains(&"docs.test".to_string())
        );
        assert!(s.attention().open().is_empty());
    }

    /// A Chrome tab over CDP whose file input holds `held` files after an upload.
    struct UploadPage {
        held: Arc<AtomicUsize>,
        log: Mutex<Vec<String>>,
        events: tokio::sync::broadcast::Sender<bagent_cdp::Event>,
    }

    #[async_trait::async_trait]
    impl CdpTransport for UploadPage {
        async fn send(
            &self,
            _: Option<&str>,
            method: &str,
            p: Value,
        ) -> bagent_core::Result<Value> {
            lock(&self.log).push(format!("{method} {p}"));
            let func = p["functionDeclaration"].as_str().unwrap_or_default();
            Ok(match method {
                "Page.getFrameTree" => json!({"frameTree": {"frame":
                    {"id": "TOP", "url": "https://jobs.test/apply", "loaderId": "L"}}}),
                "Runtime.evaluate" if p["expression"] == "location.href" => {
                    json!({"result": {"value": "https://jobs.test/apply"}})
                }
                "Runtime.callFunctionOn" if func.contains("__bagentHeld;") => {
                    json!({"result": {"value": self.held.load(Ordering::SeqCst)}})
                }
                "DOM.describeNode" => json!({"node": {"backendNodeId": 42}}),
                "DOM.resolveNode" => json!({"object": {"objectId": "input1"}}),
                // `#cv` matches one element.
                "Runtime.getProperties" => {
                    json!({"result": [{"name": "0", "value": {"objectId": "input1"}}]})
                }
                _ => json!({"result": {"objectId": "input1"}}),
            })
        }
        fn events(&self) -> tokio::sync::broadcast::Receiver<bagent_cdp::Event> {
            self.events.subscribe()
        }
    }

    #[tokio::test]
    async fn an_upload_through_the_guard_that_holds_no_files_asks_for_file_access() {
        let (s, _, paths, tx, mut rx) = linked(
            "notice-upload",
            &[],
            json!({"type": "hello", "ext_version": "0.4.0", "file_access": false}),
        )
        .await;
        // The extension has tab 5 attached; the daemon drives it over CDP.
        tx.send(json!({"type": "attached", "tab_id": 5})).unwrap();
        for _ in 0..200 {
            if s.relay.attached_tabs() == [5] {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let page = Arc::new(UploadPage {
            held: Arc::default(),
            log: Mutex::default(),
            events: tokio::sync::broadcast::channel(16).0,
        });
        let b = Arc::new(CdpBrowser::attach(page.clone(), None).await.unwrap());
        let dir = paths.data_dir.join("uploads");
        std::fs::create_dir_all(&dir).unwrap();
        let cv = dir.join("cv.pdf");
        std::fs::write(&cv, "x").unwrap();
        // The live config's folders reach the page, as on attach.
        b.share_upload_dirs(s.upload_dirs.clone()).await;
        let mut c = s.live_config();
        c.guard.upload_dirs = vec![dir];
        s.reload_config(c);
        let tab = TabConn {
            tab: None,
            owner: Some(Owner::User),
            cdp: Some(page.clone()),
            session: None,
            browser: s.counted(b.clone(), "5"),
            page: Some(b),
            name: None,
            task: None,
            keep: false,
        };
        *s.conn.lock().await = Some(Conn {
            tabs: HashMap::from([("5".to_string(), tab)]),
            current: Some("5".into()),
            ..Conn::new(Some(Source::Extension), Some(s.relay.clone()))
        });
        let s = Arc::new(s);
        let s2 = s.clone();
        let cv = cv.to_string_lossy().into_owned();
        let act = tokio::spawn(async move {
            call(
                &s2,
                json!({"id": "mcp-1", "action": "act", "step":
                    {"action": "upload", "target": {"locator": {"css": "#cv"}}, "paths": [cv]}}),
            )
            .await
        });
        let m = next_of(&mut rx, "attention").await;
        assert_eq!(
            (m["kind"].as_str(), m["tab_id"].as_i64()),
            (Some("file_access"), Some(5))
        );
        // The user turns access on; this time the input takes the file.
        page.held.store(1, Ordering::SeqCst);
        tx.send(json!({"type": "file_access", "allowed": true}))
            .unwrap();
        let r = tokio::time::timeout(Duration::from_secs(5), act)
            .await
            .unwrap()
            .unwrap();
        assert!(r.success, "{r:?}");
        let sets = lock(&page.log)
            .iter()
            .filter(|l| l.starts_with("DOM.setFileInputFiles"))
            .count();
        assert_eq!(sets, 2, "uploaded, then once more after the fix");
    }

    fn upload(file: &Path) -> Value {
        json!({"id": "mcp-1", "action": "act", "step": {"action": "upload",
               "target": {"ref": "e1"}, "paths": [file]}})
    }

    #[tokio::test]
    async fn an_upload_from_a_folder_not_allowed_asks_only_after_the_user_allows_it() {
        let confirm = Arc::new(Fixed(Decision::Approve, AtomicUsize::new(0)));
        let (s, fake, paths, _tx, mut rx) =
            linked_asking("notice-upload", &[], hello(), confirm.clone()).await;
        let root = temp_dir("notice-upload-files");
        let (cv, other) = (root.join("cv"), root.join("other"));
        std::fs::create_dir_all(&cv).unwrap();
        std::fs::create_dir_all(&other).unwrap();
        let file = cv.join("cv.pdf");
        std::fs::write(&file, "x").unwrap();
        let s = Arc::new(s);
        // A fresh install (no folders), then a list without this folder: the same notice.
        for dirs in [vec![], vec![other.clone()]] {
            let mut c = s.live_config();
            c.guard.upload_dirs = dirs;
            s.reload_config(c);
            let s2 = s.clone();
            let f = file.clone();
            let act = tokio::spawn(async move { call(&s2, upload(&f)).await });
            let m = next_of(&mut rx, "attention").await;
            let folder = cv.canonicalize().unwrap();
            let shown = crate::handover::folder_label(&folder, crate::config::home().as_deref());
            assert_eq!(
                (m["kind"].as_str(), m["site"].as_str()),
                (Some("upload_folder"), Some(shown.as_str()))
            );
            assert_eq!(
                m["message"],
                format!("Druzhe may only upload files from folders you allow: {shown}.")
            );
            // Nothing asked, nothing sent, nothing added yet.
            assert_eq!(confirm.1.load(Ordering::SeqCst), 0);
            assert!(lock(&fake.acts).is_empty());
            let id = m["id"].as_u64().unwrap();
            s.decline_attention(id).unwrap();
            let e = act.await.unwrap().error.unwrap();
            assert!(e.contains("declined") && e.contains("don't retry"), "{e}");
            assert!(e.contains(UPLOAD_REFUSED.trim()), "{e}");
        }
        assert!(!paths.config_file().exists());
        // "Allow this folder": added, then exactly one approval, then the upload.
        let s2 = s.clone();
        let f = file.clone();
        let act = tokio::spawn(async move { call(&s2, upload(&f)).await });
        let id = next_of(&mut rx, "attention").await["id"].as_u64().unwrap();
        s.fix_attention(id).unwrap();
        let r = act.await.unwrap();
        assert!(r.success, "{r:?}");
        assert_eq!(confirm.1.load(Ordering::SeqCst), 1);
        assert!(matches!(lock(&fake.acts)[..], [Action::Upload { .. }]));
        let folder = cv.canonicalize().unwrap();
        let saved = Config::load(&paths.config_file()).unwrap();
        assert_eq!(saved.guard.upload_dirs, [other.clone(), folder.clone()]);
        assert_eq!(s.live_config().guard.upload_dirs, saved.guard.upload_dirs);
        let lines = audit_lines(&paths.audit_log());
        let added = lines
            .iter()
            .find(|l| l["tool"] == "upload_dir_add")
            .expect("no audit line");
        assert_eq!(added["task_id"], format!("user:{}", folder.display()));
        // Next time: no notice, one more approval.
        let r = call(&s, upload(&file)).await;
        assert!(r.success, "{r:?}");
        assert_eq!(confirm.1.load(Ordering::SeqCst), 2);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn a_missing_upload_file_is_not_found_with_no_notice_or_question() {
        let confirm = Arc::new(Fixed(Decision::Approve, AtomicUsize::new(0)));
        let (s, _, _, _tx, _rx) =
            linked_asking("notice-upload-missing", &[], hello(), confirm.clone()).await;
        let r = call(&s, upload(&temp_dir("missing").join("gone.pdf"))).await;
        let e = r.error.unwrap();
        assert!(e.contains("not found"), "{e}");
        assert_eq!(confirm.1.load(Ordering::SeqCst), 0);
        assert_eq!(s.attention().open(), []);
    }

    #[tokio::test]
    async fn the_home_folder_or_root_is_never_offered_and_the_agent_cannot_add_one() {
        // A file directly in $HOME (or else in /): only read, never sent.
        let file = [crate::config::home(), Some(PathBuf::from("/"))]
            .into_iter()
            .flatten()
            .find_map(|d| {
                std::fs::read_dir(d)
                    .ok()?
                    .flatten()
                    .map(|e| e.path())
                    .find(|p| p.is_file())
            })
            .expect("no file in $HOME or /");
        let confirm = Arc::new(Fixed(Decision::Approve, AtomicUsize::new(0)));
        let (s, _, paths, _tx, mut rx) =
            linked_asking("notice-upload-home", &[], hello(), confirm.clone()).await;
        let s = Arc::new(s);
        let s2 = s.clone();
        let f = file.clone();
        let act = tokio::spawn(async move { call(&s2, upload(&f)).await });
        let m = next_of(&mut rx, "attention").await;
        assert_eq!(
            (
                m["kind"].as_str(),
                m["site"].as_str(),
                m["message"].as_str()
            ),
            (
                Some("upload_folder"),
                Some(""),
                Some("Move the file into a folder like ~/Downloads, or add a folder in Settings.")
            )
        );
        let id = m["id"].as_u64().unwrap();
        assert!(s.fix_attention(id).is_err());
        // The socket and MCP have no way to fix a notice.
        assert!(
            serde_json::from_value::<Request>(
                json!({"id": "mcp-2", "action": "attention_fix", "notice": id})
            )
            .is_err()
        );
        assert!(s.allow_upload_dir("/").is_err());
        if let Some(h) = crate::config::home() {
            assert!(s.allow_upload_dir(&h.to_string_lossy()).is_err());
        }
        s.decline_attention(id).unwrap();
        assert!(act.await.unwrap().error.unwrap().contains("declined"));
        assert!(!paths.config_file().exists());
        assert_eq!(confirm.1.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn a_folder_added_in_settings_reaches_an_attached_page_for_a_run() {
        // A run's guard reads the live list; the page must too, or the approval is wasted.
        let confirm = Arc::new(Fixed(Decision::Approve, AtomicUsize::new(0)));
        let (s, _, paths) = svc_asking("upload-run", confirm.clone()).await;
        let page = Arc::new(UploadPage {
            held: Arc::new(AtomicUsize::new(1)),
            log: Mutex::default(),
            events: tokio::sync::broadcast::channel(16).0,
        });
        let b = Arc::new(CdpBrowser::attach(page.clone(), None).await.unwrap());
        // As on attach: the page shares the service's list, attached before the folder exists.
        b.share_upload_dirs(s.upload_dirs.clone()).await;
        let dir = paths.data_dir.join("uploads");
        std::fs::create_dir_all(&dir).unwrap();
        let cv = dir.join("cv.pdf");
        std::fs::write(&cv, "x").unwrap();
        // What the Settings PUT does.
        let mut c = s.live_config();
        c.guard.upload_dirs = vec![dir];
        s.reload_config(c);
        let g = s.guard(&[]).unwrap().wrap(b, "run:upload".to_string());
        let up = Action::Upload {
            target: bagent_core::Locator::css("#cv").into(),
            paths: vec![cv.to_string_lossy().into()],
        };
        g.act(&up).await.unwrap();
        assert_eq!(confirm.1.load(Ordering::SeqCst), 1);
        assert!(
            lock(&page.log)
                .iter()
                .any(|l| l.starts_with("DOM.setFileInputFiles"))
        );
    }

    #[tokio::test]
    async fn a_folder_swapped_for_a_link_after_the_notice_is_not_added() {
        let (s, _, paths) = svc("upload-swap", Decision::Approve).await;
        let root = temp_dir("upload-swap-files").canonicalize().unwrap();
        let (cv, secret) = (root.join("cv"), root.join("secret"));
        std::fs::create_dir_all(&cv).unwrap();
        std::fs::create_dir_all(&secret).unwrap();
        // The notice offered `cv`; before the click it becomes a link to `secret`.
        std::fs::remove_dir(&cv).unwrap();
        std::os::unix::fs::symlink(&secret, &cv).unwrap();
        let e = s.allow_upload_dir(&cv.to_string_lossy()).unwrap_err();
        assert!(
            e.to_string().contains("changed since you were asked"),
            "{e}"
        );
        assert!(!paths.config_file().exists());
        // Druzhe's own data dir is never added either.
        std::fs::create_dir_all(&paths.data_dir).unwrap();
        let data = paths.data_dir.canonicalize().unwrap();
        assert!(s.allow_upload_dir(&data.to_string_lossy()).is_err());
        assert!(!paths.config_file().exists());
        s.allow_upload_dir(&secret.to_string_lossy()).unwrap();
        assert_eq!(
            Config::load(&paths.config_file())
                .unwrap()
                .guard
                .upload_dirs,
            [secret]
        );
    }

    #[tokio::test]
    async fn a_file_in_druzhes_own_folders_gets_no_folder_offer() {
        let (s, _, paths, _tx, mut rx) = linked("notice-upload-own", &[], hello()).await;
        let dir = paths.data_dir.join("flows");
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("x.json");
        std::fs::write(&file, "{}").unwrap();
        let s = Arc::new(s);
        let s2 = s.clone();
        let act = tokio::spawn(async move { call(&s2, upload(&file)).await });
        let m = next_of(&mut rx, "attention").await;
        assert_eq!(
            (m["kind"].as_str(), m["site"].as_str()),
            (Some("upload_folder"), Some(""))
        );
        let id = m["id"].as_u64().unwrap();
        assert!(s.fix_attention(id).is_err());
        s.decline_attention(id).unwrap();
        assert!(act.await.unwrap().error.unwrap().contains("declined"));
        assert!(!paths.config_file().exists());
    }
}
