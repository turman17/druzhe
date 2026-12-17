//! `druzhe mcp`'s link to the shared daemon. One session connection says who this client is
//! (its version, its host) and carries the confirmations of its own actions; each call opens
//! its own connection, so a long one (`wait_for_user`) never holds up the others. A session
//! lost with the daemon (an update's restart, `druzhe stop`) is opened again on the next call,
//! starting a daemon if none runs.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use bagent_core::{ConfirmRequest, Decision};
use serde_json::{Value, json};
use tokio::io::AsyncWriteExt;
use tokio::sync::{Notify, mpsc, watch};

use crate::api::Command;
use crate::config::Paths;
use crate::daemon::Client;
use crate::lock;
use crate::service::HOST_ID_PREFIX;

/// How long a replaced daemon gets to let go of the socket.
const REPLACE_WAIT: Duration = Duration::from_secs(10);

/// A confirmation of one of this session's actions, to ask the user by elicitation.
pub struct Ask {
    pub req: ConfirmRequest,
    ticket: u64,
    /// Closed once the question ended elsewhere (or the session went).
    done: watch::Receiver<()>,
    answers: mpsc::UnboundedSender<String>,
}

impl Ask {
    /// Answers the question; a finished one ignores it.
    pub fn respond(&self, d: Decision) {
        let line = json!({"answer": self.ticket, "approve": d == Decision::Approve});
        let _ = self.answers.send(line.to_string());
    }

    /// Resolves once the question has ended without this answer.
    pub fn withdrawn(&self) -> impl Future<Output = ()> + Send + 'static {
        let mut done = self.done.clone();
        async move { while done.changed().await.is_ok() {} }
    }
}

/// The open session.
struct Live {
    tag: String,
    /// Set once the daemon closed the session.
    closed: Arc<AtomicBool>,
    pump: tokio::task::JoinHandle<()>,
}

impl Drop for Live {
    fn drop(&mut self) {
        self.pump.abort();
    }
}

pub struct Remote {
    paths: Paths,
    version: String,
    /// The host's `clientInfo.name`, once it said.
    client: Mutex<Option<String>>,
    seq: AtomicU64,
    live: tokio::sync::Mutex<Option<Live>>,
    profile_keys: Mutex<Vec<String>>,
    asks: mpsc::UnboundedSender<Ask>,
    /// The daemon ended this session's task (`[daemon] task_idle_secs` without a request).
    task_ended: Arc<Notify>,
}

impl Remote {
    /// A client of the daemon on `paths`; confirmations to ask arrive on the receiver.
    pub fn new(paths: Paths) -> (Arc<Self>, mpsc::UnboundedReceiver<Ask>) {
        Self::with_version(paths, crate::updates::CURRENT)
    }

    pub(crate) fn with_version(
        paths: Paths,
        version: &str,
    ) -> (Arc<Self>, mpsc::UnboundedReceiver<Ask>) {
        let (asks, rx) = mpsc::unbounded_channel();
        let r = Self {
            paths,
            version: version.into(),
            client: Mutex::default(),
            seq: AtomicU64::new(0),
            live: tokio::sync::Mutex::default(),
            profile_keys: Mutex::default(),
            asks,
            task_ended: Arc::default(),
        };
        (Arc::new(r), rx)
    }

    pub fn set_client(&self, name: &str) {
        *lock(&self.client) = Some(name.into());
    }

    /// The profile key names the daemon reported when the session opened.
    pub fn profile_keys(&self) -> Vec<String> {
        lock(&self.profile_keys).clone()
    }

    /// Resolves once the daemon has ended this session's task (since the last call).
    pub async fn task_ended(&self) {
        self.task_ended.notified().await;
    }

    /// Opens the session unless it is open; returns its tag.
    pub async fn session(&self) -> Result<String> {
        let mut live = self.live.lock().await;
        if let Some(l) = live.as_ref().filter(|l| !l.closed.load(Ordering::SeqCst)) {
            return Ok(l.tag.clone());
        }
        *live = None;
        let l = self.open().await?;
        let tag = l.tag.clone();
        *live = Some(l);
        Ok(tag)
    }

    /// Ends the session (as the process exiting would).
    #[cfg(test)]
    pub(crate) async fn close(&self) {
        self.live.lock().await.take();
    }

    async fn open(&self) -> Result<Live> {
        let mut replaced = false;
        loop {
            let mut c = Client::connect_or_spawn(&self.paths).await?;
            let cmd = Command::Session {
                version: self.version.clone(),
                client: lock(&self.client).clone(),
            };
            let r = c
                .call_as(format!("{HOST_ID_PREFIX}session"), cmd, |_| {})
                .await?;
            if !r.success {
                bail!(
                    r.error
                        .unwrap_or_else(|| "the daemon refused the session".into())
                );
            }
            let data = r.data.unwrap_or_default();
            if data["replace"] == true {
                if replaced {
                    bail!("the Druzhe daemon was replaced but another version started again");
                }
                replaced = true;
                self.wait_gone().await?;
                continue;
            }
            let tag = data["session"]
                .as_str()
                .context("the daemon gave no session")?
                .to_string();
            *lock(&self.profile_keys) =
                serde_json::from_value(data["profile_keys"].clone()).unwrap_or_default();
            let closed = Arc::new(AtomicBool::new(false));
            let pump = tokio::spawn(pump(
                c,
                (self.asks.clone(), self.task_ended.clone()),
                closed.clone(),
            ));
            return Ok(Live { tag, closed, pump });
        }
    }

    /// Waits until the daemon that agreed to be replaced has let go of the socket.
    async fn wait_gone(&self) -> Result<()> {
        let deadline = tokio::time::Instant::now() + REPLACE_WAIT;
        while Client::connect(&self.paths.socket()).await.is_ok() {
            if tokio::time::Instant::now() > deadline {
                bail!("the running Druzhe daemon did not stop; run `druzhe stop`");
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        Ok(())
    }

    /// Runs `cmd` as this session; the response's data, or its error.
    pub async fn call(&self, cmd: Command) -> Result<Value> {
        let tag = self.session().await?;
        let n = self.seq.fetch_add(1, Ordering::SeqCst) + 1;
        let id = format!("{HOST_ID_PREFIX}{tag}-{n}");
        let mut c = Client::connect(&self.paths.socket())
            .await
            .context("the Druzhe daemon is gone; try again")?;
        let r = c.call_as(id, cmd, |_| {}).await?;
        if !r.success {
            return Err(anyhow!(r.error.unwrap_or_else(|| "failed".into())));
        }
        Ok(r.data.unwrap_or(Value::Null))
    }
}

/// Reads the session's events until the daemon closes it, handing each confirmation on and
/// writing the answers back.
async fn pump(
    c: Client,
    (asks, task_ended): (mpsc::UnboundedSender<Ask>, Arc<Notify>),
    closed: Arc<AtomicBool>,
) {
    let (mut lines, mut w) = c.into_parts();
    let (answers, mut out) = mpsc::unbounded_channel::<String>();
    let mut open: HashMap<u64, watch::Sender<()>> = HashMap::new();
    loop {
        tokio::select! {
            line = lines.next_line() => {
                let Ok(Some(line)) = line else { break };
                let Ok(v) = serde_json::from_str::<Value>(&line) else { continue };
                let event = &v["event"];
                if let Some(n) = event["withdrawn"].as_u64() {
                    open.remove(&n);
                } else if event["task_ended"] == true {
                    task_ended.notify_one();
                } else if let Some(c) = event.get("confirm") {
                    let (Some(ticket), Ok(req)) = (
                        c["ticket"].as_u64(),
                        serde_json::from_value::<ConfirmRequest>(c["req"].clone()),
                    ) else {
                        continue;
                    };
                    let (tx, done) = watch::channel(());
                    open.insert(ticket, tx);
                    let answers = answers.clone();
                    let _ = asks.send(Ask { req, ticket, done, answers });
                }
            }
            Some(mut line) = out.recv() => {
                line.push('\n');
                if w.write_all(line.as_bytes()).await.is_err() {
                    break;
                }
            }
        }
    }
    closed.store(true, Ordering::SeqCst);
}
