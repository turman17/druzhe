//! Daemon side of the extension relay. The extension connects to `ws://127.0.0.1:<port>/extension`,
//! pairs once (code confirmed by the user, then a random token), and forwards CDP over
//! `chrome.debugger`. `ExtRelay` exposes that connection as a `CdpTransport`.
//!
//! Host and Origin checks only stop browsers (DNS rebinding, web pages); any local process can forge
//! them, so the token is the real secret. After pairing it never crosses the wire again: both
//! sides prove they hold it with HMACs over fresh nonces (see `bagent_core::relay`).
//!
//! Pairing is single-flight with a confirm timeout, and refused while a token exists; the user
//! resets it with `ExtRelay::unpair`.

mod auth;

pub use auth::proof;

use std::collections::HashMap;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime};

use async_trait::async_trait;
use axum::Router;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{FromRequestParts, State};
use axum::http::request::Parts;
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use bagent_cdp::{CdpTransport, Event};
use bagent_core::relay::{RelayMsg, Secret, TabInfo};
use bagent_core::{Error, Result};
use futures_util::{SinkExt, StreamExt};
use serde_json::Value;
use tokio::sync::{broadcast, mpsc, oneshot};
use tokio::task::JoinHandle;

use auth::Pairing;

pub const DEFAULT_PORT: u16 = 47321;
const EVENT_CAPACITY: usize = 1024;

pub struct RelayConfig {
    /// 0 picks a free port (tests).
    pub port: u16,
    /// Where the pairing token lives (written 0600).
    pub token_path: PathBuf,
    /// Pins the extension id before pairing; otherwise the first paired id is pinned.
    pub extension_id: Option<String>,
    pub command_timeout: Duration,
    pub ping_interval: Duration,
    /// How long the user has to confirm a pairing code.
    pub pair_timeout: Duration,
}

impl RelayConfig {
    pub fn new(token_path: impl Into<PathBuf>) -> Self {
        Self {
            port: DEFAULT_PORT,
            token_path: token_path.into(),
            extension_id: None,
            command_timeout: Duration::from_secs(30),
            ping_interval: Duration::from_secs(20),
            pair_timeout: Duration::from_secs(120),
        }
    }
}

/// Asks the user to confirm the pairing code shown in the extension (CLI prompt or dashboard).
#[async_trait]
pub trait ConfirmPairing: Send + Sync {
    async fn confirm(&self, code: &str) -> bool;
}

/// Non-CDP replies the extension sends, plus our own disconnect marker so waiters stop early.
#[derive(Clone)]
enum Notice {
    Msg(RelayMsg),
    Disconnected,
}

#[derive(Default)]
struct ConnState {
    /// Generation and outbound queue of the active, authenticated connection.
    active: Option<(u64, mpsc::UnboundedSender<RelayMsg>)>,
    next_gen: u64,
    replies: HashMap<u64, oneshot::Sender<Result<Value>>>,
}

struct Inner {
    config: RelayConfig,
    port: u16,
    confirm: Arc<dyn ConfirmPairing>,
    pairing: Mutex<Option<Pairing>>,
    /// A pairing is waiting for the user; only one at a time.
    pairing_pending: AtomicBool,
    /// A token issued on a socket whose extension has not confirmed the code in its popup
    /// yet. It is dropped when that socket closes first, so pairing can start over.
    unconfirmed: Mutex<Option<String>>,
    conn: Mutex<ConnState>,
    events: broadcast::Sender<Event>,
    notices: broadcast::Sender<Notice>,
    /// The last authenticated extension, kept after it disconnects.
    ext: Mutex<Option<ExtensionInfo>>,
}

/// What the last authenticated extension reported, for status displays.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtensionInfo {
    /// `ext_version` from its hello.
    pub version: String,
    /// When it last sent anything (pongs included).
    pub last_seen: SystemTime,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

pub struct ExtRelay {
    inner: Arc<Inner>,
    addr: SocketAddr,
    next_id: AtomicU64,
    server: JoinHandle<()>,
}

impl ExtRelay {
    /// Binds 127.0.0.1 only and serves `/extension` in the background until dropped.
    pub async fn bind(config: RelayConfig, confirm: Arc<dyn ConfirmPairing>) -> Result<Self> {
        let pairing = auth::load(&config.token_path)?;
        let listener =
            tokio::net::TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, config.port)))
                .await?;
        let addr = listener.local_addr()?;
        let inner = Arc::new(Inner {
            config,
            port: addr.port(),
            confirm,
            pairing: Mutex::new(pairing),
            pairing_pending: AtomicBool::new(false),
            unconfirmed: Mutex::default(),
            conn: Mutex::default(),
            events: broadcast::channel(EVENT_CAPACITY).0,
            notices: broadcast::channel(EVENT_CAPACITY).0,
            ext: Mutex::default(),
        });
        let app = Router::new()
            .route("/extension", get(upgrade))
            .with_state(inner.clone());
        let server = tokio::spawn(async move {
            if let Err(e) = axum::serve(listener, app).await {
                tracing::error!("relay server: {e}");
            }
        });
        Ok(Self {
            inner,
            addr,
            next_id: AtomicU64::new(1),
            server,
        })
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.addr
    }

    pub fn is_connected(&self) -> bool {
        lock(&self.inner.conn).active.is_some()
    }

    /// The last authenticated extension's version and when it was last heard from.
    pub fn extension_info(&self) -> Option<ExtensionInfo> {
        lock(&self.inner.ext).clone()
    }

    /// User-initiated reset: forgets the token (file and memory) and drops the connection,
    /// so the next unpaired extension can pair.
    pub fn unpair(&self) -> Result<()> {
        self.inner.forget(&mut lock(&self.inner.pairing))?;
        self.inner.deactivate(None);
        Ok(())
    }

    /// Attaches `chrome.debugger` to a tab; resolves when the extension reports `Attached`.
    pub async fn attach(&self, tab_id: i64) -> Result<()> {
        self.request(RelayMsg::Attach { tab_id }, |m| match m {
            RelayMsg::Attached { tab_id: t } if *t == tab_id => Some(Ok(())),
            RelayMsg::Detached { tab_id: t, reason } if t.is_none_or(|t| t == tab_id) => Some(Err(
                Error::Transport(format!("tab {tab_id} detached: {reason}")),
            )),
            _ => None,
        })
        .await
    }

    pub async fn list_tabs(&self) -> Result<Vec<TabInfo>> {
        self.request(RelayMsg::ListTabs, |m| match m {
            RelayMsg::Tabs { tabs } => Some(Ok(tabs.clone())),
            _ => None,
        })
        .await
    }

    /// Sends `msg` and waits for the first notice `pick` accepts.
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
                    Ok(Notice::Msg(m)) => {
                        if let Some(res) = pick(&m) {
                            return res;
                        }
                    }
                    Ok(Notice::Disconnected) | Err(broadcast::error::RecvError::Closed) => {
                        return Err(Error::Transport("extension disconnected".into()));
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => {}
                }
            }
        };
        tokio::time::timeout(self.inner.config.command_timeout, wait)
            .await
            .map_err(|_| Error::Timeout("waiting for extension".into()))?
    }
}

impl Drop for ExtRelay {
    fn drop(&mut self) {
        self.server.abort();
        self.inner.deactivate(None);
    }
}

#[async_trait]
impl CdpTransport for ExtRelay {
    async fn send(&self, session_id: Option<&str>, method: &str, params: Value) -> Result<Value> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        {
            let mut c = lock(&self.inner.conn);
            let Some((_, out)) = &c.active else {
                return Err(Error::Transport("extension not connected".into()));
            };
            let msg = RelayMsg::Cdp {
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
        let timeout = self.inner.config.command_timeout;
        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(res)) => res,
            Ok(Err(_)) => Err(Error::Transport(format!(
                "extension disconnected during {method}"
            ))),
            Err(_) => {
                lock(&self.inner.conn).replies.remove(&id);
                Err(Error::Timeout(format!("{method} after {timeout:?}")))
            }
        }
    }

    fn events(&self) -> broadcast::Receiver<Event> {
        self.inner.events.subscribe()
    }
}

impl Inner {
    /// Forgets the token, file and memory.
    fn forget(&self, current: &mut Option<Pairing>) -> Result<()> {
        match std::fs::remove_file(&self.config.token_path) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
        *current = None;
        *lock(&self.unconfirmed) = None;
        Ok(())
    }

    /// Forgets `token` if it is still the paired one and no extension confirmed it.
    fn drop_unconfirmed(&self, token: &str) -> Result<()> {
        let mut current = lock(&self.pairing);
        let unconfirmed = lock(&self.unconfirmed).as_deref() == Some(token);
        if unconfirmed && current.as_ref().is_some_and(|p| p.token == token) {
            tracing::info!("relay: pairing not confirmed in the extension; token dropped");
            self.forget(&mut current)?;
        }
        Ok(())
    }

    fn post(&self, msg: RelayMsg) -> Result<()> {
        let c = lock(&self.conn);
        match &c.active {
            Some((_, out)) if out.send(msg).is_ok() => Ok(()),
            _ => Err(Error::Transport("extension not connected".into())),
        }
    }

    /// Makes a connection the active one. Dropping the previous sender closes the old socket, and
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
            let _ = self.notices.send(Notice::Disconnected);
        }
        generation
    }

    /// Deactivates `generation` (or whatever is active for `None`) if it is still current.
    fn deactivate(&self, generation: Option<u64>) {
        let mut c = lock(&self.conn);
        match (&c.active, generation) {
            (Some((g, _)), Some(want)) if *g != want => return,
            (None, _) => return,
            _ => {}
        }
        c.active = None;
        c.replies.clear();
        drop(c);
        let _ = self.notices.send(Notice::Disconnected);
    }

    fn is_current(&self, generation: u64) -> bool {
        matches!(lock(&self.conn).active, Some((g, _)) if g == generation)
    }

    fn dispatch(&self, generation: u64, msg: RelayMsg) {
        // A replaced connection may still flush a few frames; they belong to nobody now.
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
                session_id,
                method,
                params,
            } => {
                let _ = self.events.send(Event {
                    session_id,
                    method,
                    params,
                });
            }
            RelayMsg::Pong => {}
            m @ (RelayMsg::Attached { .. } | RelayMsg::Detached { .. } | RelayMsg::Tabs { .. }) => {
                let _ = self.notices.send(Notice::Msg(m));
            }
            other => tracing::debug!("relay: unexpected message from extension: {other:?}"),
        }
    }

    fn host_ok(&self, headers: &HeaderMap) -> bool {
        let Some(host) = headers.get(header::HOST).and_then(|h| h.to_str().ok()) else {
            return false;
        };
        // We bind IPv4 loopback only, so IPv6 literals never legitimately reach us.
        let (name, port) = host
            .rsplit_once(':')
            .map_or((host, None), |(n, p)| (n, Some(p)));
        let name_ok = matches!(name, "127.0.0.1" | "localhost");
        let port_ok = port.is_none_or(|p| p.parse() == Ok(self.port));
        name_ok && port_ok
    }

    /// Returns the extension id when the Origin is an allowed `chrome-extension://` origin.
    fn origin_ok(&self, headers: &HeaderMap) -> Option<String> {
        let origin = headers.get(header::ORIGIN)?.to_str().ok()?;
        let id = origin.strip_prefix("chrome-extension://")?;
        if id.is_empty() || !id.bytes().all(|b| b.is_ascii_lowercase()) {
            return None;
        }
        let paired = lock(&self.pairing).as_ref().map(|p| p.extension_id.clone());
        match self.config.extension_id.clone().or(paired) {
            Some(allowed) if allowed != id => None,
            _ => Some(id.to_string()),
        }
    }
}

/// Host and Origin checks as an extractor, so a bad request is refused before the upgrade.
struct Checked(String);

impl FromRequestParts<Arc<Inner>> for Checked {
    type Rejection = Response;

    async fn from_request_parts(
        parts: &mut Parts,
        inner: &Arc<Inner>,
    ) -> std::result::Result<Self, Self::Rejection> {
        if !inner.host_ok(&parts.headers) {
            return Err((StatusCode::FORBIDDEN, "bad host").into_response());
        }
        match inner.origin_ok(&parts.headers) {
            Some(id) => Ok(Checked(id)),
            None => Err((StatusCode::FORBIDDEN, "bad origin").into_response()),
        }
    }
}

async fn upgrade(
    State(inner): State<Arc<Inner>>,
    Checked(ext_id): Checked,
    ws: WebSocketUpgrade,
) -> Response {
    ws.on_upgrade(move |socket| async move {
        if let Err(e) = handle(socket, inner, ext_id).await {
            tracing::debug!("relay connection: {e}");
        }
    })
}

async fn recv(socket: &mut WebSocket) -> Option<RelayMsg> {
    while let Some(Ok(msg)) = socket.next().await {
        match msg {
            Message::Text(t) => match serde_json::from_str(t.as_str()) {
                Ok(m) => return Some(m),
                Err(e) => tracing::warn!("relay: unparsable message: {e}"),
            },
            Message::Close(_) => return None,
            _ => {}
        }
    }
    None
}

async fn send_msg(socket: &mut WebSocket, msg: &RelayMsg) -> Result<()> {
    let text = serde_json::to_string(msg)?;
    socket
        .send(Message::Text(text.into()))
        .await
        .map_err(|e| Error::Transport(e.to_string()))
}

async fn handle(mut socket: WebSocket, inner: Arc<Inner>, ext_id: String) -> Result<()> {
    let hello = tokio::time::timeout(inner.config.command_timeout, recv(&mut socket))
        .await
        .map_err(|_| Error::Timeout("hello".into()))?;
    let (res, version) = match hello {
        Some(RelayMsg::Hello {
            nonce: Some(n),
            ext_version,
        }) => (
            authenticate(&mut socket, &inner, &n).await.map(|()| None),
            ext_version,
        ),
        Some(RelayMsg::Hello {
            nonce: None,
            ext_version,
        }) => (
            pair(&mut socket, &inner, ext_id).await.map(Some),
            ext_version,
        ),
        _ => (Err(Error::Denied("expected hello".into())), String::new()),
    };
    let issued = match res {
        Ok(issued) => issued,
        Err(e) => {
            let _ = socket.close().await;
            return Err(e);
        }
    };
    *lock(&inner.ext) = Some(ExtensionInfo {
        version,
        last_seen: SystemTime::now(),
    });
    let acked = run(socket, inner.clone()).await;
    if let Some(token) = issued
        && !acked
    {
        inner.drop_unconfirmed(&token)?;
    }
    Ok(())
}

/// Challenge-response with the paired token: we prove first (so an extension never serves an
/// impostor daemon), then the extension must.
async fn authenticate(socket: &mut WebSocket, inner: &Inner, theirs: &str) -> Result<()> {
    if !auth::nonce_ok(theirs) {
        return Err(Error::Denied("bad nonce".into()));
    }
    let Some(token) = lock(&inner.pairing).as_ref().map(|p| p.token.clone()) else {
        return Err(Error::Denied("not paired".into()));
    };
    let mine = auth::new_nonce()?;
    let proof = auth::proof(&token, auth::DAEMON, theirs, &mine)?;
    send_msg(
        socket,
        &RelayMsg::Challenge {
            nonce: mine.clone(),
            proof,
        },
    )
    .await?;
    let reply = tokio::time::timeout(inner.config.command_timeout, recv(socket))
        .await
        .map_err(|_| Error::Timeout("auth".into()))?;
    let want = auth::proof(&token, auth::EXTENSION, &mine, theirs)?;
    match reply {
        Some(RelayMsg::Auth { proof }) if auth::ct_eq(want.as_bytes(), proof.as_bytes()) => {
            // Only an extension that stored the token (the user confirmed) can prove it.
            *lock(&inner.unconfirmed) = None;
            Ok(())
        }
        _ => Err(Error::Denied("bad proof".into())),
    }
}

/// Clears `pairing_pending` however the pairing ends.
struct PendingSlot<'a>(&'a AtomicBool);

impl Drop for PendingSlot<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

/// Issues a token once the user confirmed the code here; returns it, still unconfirmed by
/// the extension.
async fn pair(socket: &mut WebSocket, inner: &Inner, ext_id: String) -> Result<String> {
    if lock(&inner.pairing).is_some() {
        return Err(Error::Denied("already paired; unpair first".into()));
    }
    if inner
        .pairing_pending
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        return Err(Error::Denied("another pairing is pending".into()));
    }
    let _slot = PendingSlot(&inner.pairing_pending);
    let code = auth::pairing_code()?;
    send_msg(socket, &RelayMsg::Pair { code: code.clone() }).await?;
    let confirmed = tokio::time::timeout(inner.config.pair_timeout, inner.confirm.confirm(&code))
        .await
        .unwrap_or(false);
    if !confirmed {
        return Err(Error::Denied("pairing declined or timed out".into()));
    }
    let pairing = Pairing {
        token: auth::new_token()?,
        extension_id: ext_id,
    };
    {
        // Re-check under the lock: an unpaired race must not replace a token.
        let mut current = lock(&inner.pairing);
        if current.is_some() {
            return Err(Error::Denied("already paired".into()));
        }
        auth::save(&inner.config.token_path, &pairing)?;
        *current = Some(pairing.clone());
        *lock(&inner.unconfirmed) = Some(pairing.token.clone());
    }
    let sent = send_msg(
        socket,
        &RelayMsg::Paired {
            token: Secret(pairing.token.clone()),
        },
    )
    .await;
    if let Err(e) = sent {
        inner.drop_unconfirmed(&pairing.token)?;
        return Err(e);
    }
    Ok(pairing.token)
}

/// Pumps the active connection until either side closes or a newer connection replaces it.
/// Returns whether the extension sent anything: after a pairing, its ack that the user
/// confirmed the code (an unconfirmed extension stays silent).
async fn run(mut socket: WebSocket, inner: Arc<Inner>) -> bool {
    let mut heard = false;
    let (out, mut out_rx) = mpsc::unbounded_channel();
    let generation = inner.activate(out);
    // The first tick fires at once, which doubles as the "you are live" signal to the extension.
    let mut ping = tokio::time::interval(inner.config.ping_interval);
    loop {
        tokio::select! {
            msg = out_rx.recv() => match msg {
                Some(m) => if send_msg(&mut socket, &m).await.is_err() { break },
                None => break,
            },
            _ = ping.tick() => if send_msg(&mut socket, &RelayMsg::Ping).await.is_err() { break },
            msg = recv(&mut socket) => match msg {
                Some(m) => {
                    heard = true;
                    inner.dispatch(generation, m);
                }
                None => break,
            },
        }
    }
    inner.deactivate(Some(generation));
    let _ = socket.close().await;
    heard
}
