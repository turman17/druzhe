//! Daemon side of the extension relay. Chrome starts `bagent` as a native messaging host, which
//! opens an `extension_link` on the daemon socket and pipes `RelayMsg` JSON lines both ways;
//! `ExtRelay::serve` runs one such link. The extension forwards CDP over `chrome.debugger`, and
//! `ExtRelay` exposes that as a `CdpTransport`.
//!
//! There is no handshake secret: Chrome checks the extension id against the host manifest's
//! `allowed_origins`, and only the same user can open the 0600 daemon socket. A link counts as
//! connected once the extension said `hello`; a newer link replaces an older one.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime};

use async_trait::async_trait;
use bagent_cdp::{CdpTransport, Event};
use bagent_core::relay::{RelayMsg, TabInfo};
use bagent_core::{Error, Result};
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::{broadcast, mpsc, oneshot};

const EVENT_CAPACITY: usize = 1024;

pub struct RelayConfig {
    pub command_timeout: Duration,
    pub ping_interval: Duration,
}

impl Default for RelayConfig {
    fn default() -> Self {
        Self {
            command_timeout: Duration::from_secs(30),
            ping_interval: Duration::from_secs(20),
        }
    }
}

/// Non-CDP replies the extension sends, plus our own disconnect marker so waiters stop early.
#[derive(Clone)]
enum Notice {
    Msg(RelayMsg),
    Disconnected,
}

#[derive(Default)]
struct ConnState {
    /// Generation and outbound queue of the active link (one that said hello).
    active: Option<(u64, mpsc::UnboundedSender<RelayMsg>)>,
    next_gen: u64,
    replies: HashMap<u64, oneshot::Sender<Result<Value>>>,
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
    /// The tab the extension last reported attached, by our `Attach` or from its popup.
    adopted: Mutex<Option<i64>>,
}

/// What the last extension reported, for status displays.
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
    next_id: AtomicU64,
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
                adopted: Mutex::default(),
            }),
            next_id: AtomicU64::new(1),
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
    pub fn is_connected(&self) -> bool {
        lock(&self.inner.conn).active.is_some()
    }

    /// The last extension's version and when it was last heard from.
    pub fn extension_info(&self) -> Option<ExtensionInfo> {
        lock(&self.inner.ext).clone()
    }

    /// The tab the extension last reported attached (the popup's "Attach this tab" included),
    /// until it detaches.
    pub fn adopted(&self) -> Option<i64> {
        *lock(&self.inner.adopted)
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
        let res = loop {
            tokio::select! {
                msg = out_rx.recv() => match msg {
                    Some(m) => if let Err(e) = send_line(&mut writer, &m).await { break Err(e) },
                    None => break Ok(()),
                },
                _ = ping.tick(), if generation.is_some() => {
                    if let Err(e) = send_line(&mut writer, &RelayMsg::Ping).await { break Err(e) }
                }
                line = lines.next_line() => match line {
                    Ok(Some(l)) if l.trim().is_empty() => {}
                    Ok(Some(l)) => match serde_json::from_str::<RelayMsg>(&l) {
                        Ok(RelayMsg::Hello { ext_version }) => {
                            *lock(&inner.ext) = Some(ExtensionInfo {
                                version: ext_version,
                                last_seen: SystemTime::now(),
                            });
                            if let Some(o) = out.take() {
                                generation = Some(inner.activate(o));
                            }
                            if let Err(e) = send_line(&mut writer, &inner.welcome_msg()).await {
                                break Err(e);
                            }
                        }
                        Ok(m) => match generation {
                            Some(g) => inner.dispatch(g, m),
                            None => tracing::debug!("relay: message before hello: {m:?}"),
                        },
                        Err(e) => tracing::warn!("relay: unparsable message: {e}"),
                    },
                    Ok(None) => break Ok(()),
                    Err(e) => break Err(e.into()),
                },
            }
        };
        if let Some(g) = generation {
            inner.deactivate(Some(g));
        }
        res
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
                        return Err(Error::Other(format!("extension: {message}")));
                    }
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
                tab_id: None,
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
                session_id,
                method,
                params,
                ..
            } => {
                let _ = self.events.send(Event {
                    session_id,
                    method,
                    params,
                });
            }
            RelayMsg::Pong => {}
            m @ (RelayMsg::Attached { .. }
            | RelayMsg::Detached { .. }
            | RelayMsg::Tabs { .. }
            | RelayMsg::Error { .. }) => {
                match &m {
                    RelayMsg::Attached { tab_id } => *lock(&self.adopted) = Some(*tab_id),
                    RelayMsg::Detached { tab_id, .. } => {
                        let mut a = lock(&self.adopted);
                        if tab_id.is_none() || *tab_id == *a {
                            *a = None;
                        }
                    }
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
