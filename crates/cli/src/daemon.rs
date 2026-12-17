//! The daemon process: a Unix socket (0600) speaking the JSON-lines API, a pid file, and
//! an idle exit. Clients autostart it as a detached `druzhe daemon` when the socket is dead.
//! Every agent's `druzhe mcp` is a client of this one daemon, which holds Chrome and outlives
//! them: it stays up while any of their sessions is connected, then exits once idle.

use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixListener;
use tokio::net::UnixStream;
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};
use tokio::sync::mpsc;

use std::collections::HashMap;

use bagent_core::{ConfirmRequest, Decision};
use serde_json::json;

use crate::api::{Command, Request, Response};
use crate::config::{Config, Paths};
use crate::confirm::Ticket;
use crate::lock;
use crate::service::Service;

const STARTUP_TIMEOUT: Duration = Duration::from_secs(10);

/// Runs the daemon in the foreground until `shutdown` or the idle timeout.
pub async fn run(paths: Paths, config: Config) -> Result<()> {
    std::fs::create_dir_all(&paths.data_dir)?;
    init_logging(&paths.log_file())?;
    let listener = bind(&paths.socket()).await?;
    let pid_file = paths.pid_file();
    std::fs::write(&pid_file, format!("{}\n", std::process::id()))?;
    let idle = Duration::from_secs(config.daemon.idle_timeout_secs);
    let result = async {
        let svc = Arc::new(Service::open(paths.clone(), config).await?);
        tracing::info!(socket = %paths.socket().display(), "daemon started");
        crate::ui::resume_for(svc.clone()).await;
        serve(listener, svc, idle).await
    }
    .await;
    let _ = std::fs::remove_file(paths.socket());
    let _ = std::fs::remove_file(&pid_file);
    // A dashboard the extension opened went with this process.
    crate::ui::forget_dashboard(&paths);
    tracing::info!("daemon stopped");
    result
}

pub(crate) fn init_logging(path: &Path) -> Result<()> {
    let file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .with_context(|| format!("open log {}", path.display()))?;
    let filter = tracing_subscriber::EnvFilter::try_from_env("BAGENT_LOG")
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"));
    // Already set (tests, embedding) is fine.
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_ansi(false)
        .with_writer(std::sync::Mutex::new(file))
        .try_init();
    Ok(())
}

/// Binds the socket with mode 0600 in a 0700 dir. Refuses if a live daemon answers on it;
/// a stale socket file from a crash is removed.
pub async fn bind(path: &Path) -> Result<UnixListener> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
        // Only tighten dirs we own; `$XDG_RUNTIME_DIR` is already 0700.
        if dir.metadata()?.permissions().mode() & 0o077 != 0 && dir.ends_with(".browser-agent") {
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
        }
    }
    if path.exists() {
        if UnixStream::connect(path).await.is_ok() {
            bail!("a daemon is already running on {}", path.display());
        }
        std::fs::remove_file(path)?;
    }
    let listener = UnixListener::bind(path).with_context(|| format!("bind {}", path.display()))?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    Ok(listener)
}

/// Accepts clients until shutdown is requested or nothing happened for `idle`.
pub async fn serve(listener: UnixListener, svc: Arc<Service>, idle: Duration) -> Result<()> {
    let workers = svc.start_workers();
    let r = accept(listener, &svc, idle).await;
    workers.iter().for_each(tokio::task::JoinHandle::abort);
    r
}

/// Who gets in: requests in flight and sessions are admitted, and a newer version's
/// replacement granted, under one lock, so nothing is admitted once the daemon is going.
#[derive(Default)]
struct Gate(Mutex<GateState>);

#[derive(Default)]
struct GateState {
    inflight: usize,
    /// A replacement was granted: the daemon is going, nothing new gets in.
    closing: bool,
}

const CLOSING: &str = "this Druzhe daemon is stopping for another version; try again";

impl Gate {
    /// Admits a request; it counts as in flight until the guard drops.
    fn enter(&self) -> Result<Admitted<'_>> {
        let mut g = lock(&self.0);
        if g.closing {
            bail!(CLOSING);
        }
        g.inflight += 1;
        Ok(Admitted(self))
    }

    /// Admits a session, registering it with `svc`; returns its tag.
    fn open_session(&self, svc: &Service) -> Result<String> {
        let g = lock(&self.0);
        if g.closing {
            bail!(CLOSING);
        }
        Ok(svc.session_opened())
    }

    /// Grants a replacement when no session and no request is in: from then on none is.
    fn replace(&self, svc: &Service) -> bool {
        let mut g = lock(&self.0);
        g.closing = svc.sessions() == 0 && g.inflight == 0;
        g.closing
    }

    fn idle(&self) -> bool {
        lock(&self.0).inflight == 0
    }
}

struct Admitted<'a>(&'a Gate);

impl Drop for Admitted<'_> {
    fn drop(&mut self) {
        lock(&self.0.0).inflight -= 1;
    }
}

async fn accept(listener: UnixListener, svc: &Arc<Service>, idle: Duration) -> Result<()> {
    let inflight = Arc::new(Gate::default());
    let mut tick = tokio::time::interval(idle.min(Duration::from_secs(30)));
    loop {
        tokio::select! {
            accepted = listener.accept() => {
                let (stream, _) = accepted?;
                let (svc, inflight) = (svc.clone(), inflight.clone());
                tokio::spawn(async move {
                    if let Err(e) = handle_conn(stream, svc, inflight).await {
                        tracing::debug!("client: {e}");
                    }
                });
            }
            () = svc.shutdown_requested() => return Ok(()),
            _ = tick.tick() => {
                // A scheduled flow needs the daemon up, and so does a dashboard the
                // extension's gear opened in a plain daemon.
                if inflight.idle()
                    && svc.sessions() == 0
                    && svc.idle_for() >= idle
                    && !svc.has_schedules()
                    && !(svc.mode() == "daemon" && svc.dashboard_url().is_some())
                {
                    tracing::info!("idle for {idle:?}, exiting");
                    return Ok(());
                }
            }
        }
    }
}

async fn handle_conn(stream: UnixStream, svc: Arc<Service>, inflight: Arc<Gate>) -> Result<()> {
    let (r, mut w) = stream.into_split();
    let mut lines = BufReader::new(r).lines();
    while let Some(line) = lines.next_line().await? {
        if line.trim().is_empty() {
            continue;
        }
        let resp = match serde_json::from_str::<Request>(&line) {
            Ok(Request {
                id,
                cmd: Command::ExtensionLink,
            }) => {
                // Not a request: the native host keeps this open while Chrome runs, so it
                // neither counts as activity nor holds off the idle exit.
                write_line(
                    &mut w,
                    &Response::ok(id, serde_json::json!({"linked": true})),
                )
                .await?;
                tracing::info!("extension linked");
                let res = svc.relay().serve(lines.into_inner(), w).await;
                tracing::info!("extension unlinked");
                return Ok(res?);
            }
            Ok(Request {
                id,
                cmd: Command::Session { version, client },
            }) => {
                let conn = (lines, w);
                return session(conn, &svc, &inflight, id, &version, client.as_deref()).await;
            }
            Ok(Request {
                id,
                cmd: Command::UiStart { port },
            }) => match crate::ui::start_for(svc.clone(), port).await {
                Ok(data) => Response::ok(id, data),
                Err(e) => Response::err(id, format!("{e:#}")),
            },
            Ok(req) => match inflight.enter() {
                Ok(_admitted) => handle_streaming(&svc, req, &mut w).await?,
                Err(e) => Response::err(req.id, e.to_string()),
            },
            Err(e) => {
                let id = serde_json::from_str::<serde_json::Value>(&line)
                    .ok()
                    .and_then(|v| v["id"].as_str().map(String::from))
                    .unwrap_or_default();
                Response::err(id, format!("bad request: {e}"))
            }
        };
        write_line(&mut w, &resp).await?;
    }
    Ok(())
}

/// One `druzhe mcp` session (`Command::Session`): checks its version, then until the client
/// closes the connection streams it the confirmations of its own actions (never another
/// session's or the CLI's) and takes its answers to them.
async fn session(
    (mut lines, mut w): (tokio::io::Lines<BufReader<OwnedReadHalf>>, OwnedWriteHalf),
    svc: &Arc<Service>,
    gate: &Gate,
    id: String,
    version: &str,
    client: Option<&str>,
) -> Result<()> {
    let ours = crate::updates::CURRENT;
    if version != ours {
        // Never pull Chrome from under another agent, or from a request in flight.
        if gate.replace(svc) {
            tracing::info!("replaced by a Druzhe {version} session");
            write_line(&mut w, &Response::ok(id, json!({"replace": true}))).await?;
            svc.request_shutdown();
            return Ok(());
        }
        let msg = version_conflict(ours, svc.sessions(), version);
        return write_line(&mut w, &Response::err(id, msg)).await;
    }
    let tag = match gate.open_session(svc) {
        Ok(tag) => tag,
        Err(e) => return write_line(&mut w, &Response::err(id, e.to_string())).await,
    };
    let _closed = Closed(svc, &tag);
    // Only this session's questions: another's never counts it as someone to ask.
    let mut tickets = svc.confirm_hub().map(|h| {
        let tag = tag.clone();
        h.subscribe_where(move |req| session_asks(req, &tag))
    });
    let mut task_ends = svc.task_ends();
    tracing::info!(client, session = %tag, "session opened");
    let hello = json!({
        "session": tag,
        "version": ours,
        "pid": std::process::id(),
        "sessions": svc.sessions(),
        "profile_keys": svc.profile_keys(),
    });
    write_line(&mut w, &Response::ok(id.clone(), hello)).await?;
    let mut asked: HashMap<u64, Ticket> = HashMap::new();
    let (ended, mut withdrawn) = mpsc::unbounded_channel();
    loop {
        tokio::select! {
            Some(t) = async { tickets.as_mut()?.recv().await } => {
                let ended = ended.clone();
                let gone = t.withdrawn();
                let n = t.id;
                tokio::spawn(async move {
                    gone.await;
                    let _ = ended.send(n);
                });
                let event = json!({"confirm": {
                    "ticket": t.id, "req": t.req, "expires_at": t.expires_at,
                }});
                write_line(&mut w, &json!({"id": id, "event": event})).await?;
                asked.insert(t.id, t);
            }
            done = task_ends.recv() => {
                if matches!(&done, Ok(t) if *t == tag) {
                    write_line(&mut w, &json!({"id": id, "event": {"task_ended": true}})).await?;
                }
            }
            Some(n) = withdrawn.recv() => {
                if asked.remove(&n).is_some() {
                    let event = json!({"withdrawn": n});
                    write_line(&mut w, &json!({"id": id, "event": event})).await?;
                }
            }
            line = lines.next_line() => {
                let Some(line) = line? else { break };
                let Ok(a) = serde_json::from_str::<Answer>(&line) else {
                    tracing::debug!("session {tag}: bad answer line");
                    continue;
                };
                // Only a question this session was asked.
                if let Some(t) = asked.get(&a.answer) {
                    t.respond(if a.approve { Decision::Approve } else { Decision::Deny });
                }
            }
        }
    }
    tracing::info!(session = %tag, "session closed");
    Ok(())
}

/// What a session's client tells a daemon of another version that others still use.
fn version_conflict(running: &str, others: usize, ours: &str) -> String {
    format!(
        "Druzhe {running} is running for {others} other agent session(s), and this agent's \
         Druzhe is {ours}. Agents share one Druzhe: reconnect this agent's Druzhe MCP server \
         (or restart the agent) to use the installed version, or once the other agents are \
         done, run `druzhe stop` and try again."
    )
}

/// A session's answer to one of its confirmations.
#[derive(serde::Deserialize)]
struct Answer {
    answer: u64,
    approve: bool,
}

/// True when confirmation `req` comes from an action or flow run of session `tag`.
fn session_asks(req: &ConfirmRequest, tag: &str) -> bool {
    let of = |id: &str| crate::service::session_of(id) == Some(tag);
    req.task_id.strip_prefix("act:").is_some_and(of) || req.run_id.as_deref().is_some_and(of)
}

/// Ends the session when its connection goes, however it goes.
struct Closed<'a>(&'a Service, &'a str);

impl Drop for Closed<'_> {
    fn drop(&mut self) {
        self.0.session_closed(self.1);
    }
}

/// Handles one request, writing the events it emits as `{"id", "event"}` lines meanwhile.
async fn handle_streaming(svc: &Service, req: Request, w: &mut OwnedWriteHalf) -> Result<Response> {
    let id = req.id.clone();
    let (tx, mut rx) = mpsc::unbounded_channel();
    let handled = svc.handle_with(req, Some(tx));
    tokio::pin!(handled);
    let resp = loop {
        tokio::select! {
            resp = &mut handled => break resp,
            Some(event) = rx.recv() => {
                write_line(w, &serde_json::json!({"id": id, "event": event})).await?;
            }
        }
    };
    while let Ok(event) = rx.try_recv() {
        write_line(w, &serde_json::json!({"id": id, "event": event})).await?;
    }
    Ok(resp)
}

async fn write_line(w: &mut OwnedWriteHalf, v: &impl serde::Serialize) -> Result<()> {
    let mut out = serde_json::to_vec(v)?;
    out.push(b'\n');
    w.write_all(&out).await?;
    Ok(())
}

/// One connection to the daemon; requests on it run in order.
pub struct Client {
    lines: tokio::io::Lines<BufReader<OwnedReadHalf>>,
    w: OwnedWriteHalf,
    next_id: u64,
}

impl Client {
    pub async fn connect(socket: &Path) -> Result<Self> {
        let stream = UnixStream::connect(socket).await?;
        let (r, w) = stream.into_split();
        Ok(Self {
            lines: BufReader::new(r).lines(),
            w,
            next_id: 1,
        })
    }

    /// Connects, starting a detached daemon first if none answers.
    pub async fn connect_or_spawn(paths: &Paths) -> Result<Self> {
        let socket = paths.socket();
        if let Ok(c) = Self::connect(&socket).await {
            return Ok(c);
        }
        spawn_daemon()?;
        let deadline = tokio::time::Instant::now() + STARTUP_TIMEOUT;
        loop {
            match Self::connect(&socket).await {
                Ok(c) => return Ok(c),
                Err(_) if tokio::time::Instant::now() < deadline => {
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
                Err(e) => {
                    return Err(e).context(format!(
                        "daemon did not start; see {}",
                        paths.log_file().display()
                    ));
                }
            }
        }
    }

    pub async fn call(&mut self, cmd: Command) -> Result<Response> {
        self.call_streaming(cmd, |_| {}).await
    }

    /// Like `call`, passing each event the daemon streams before the response to `on_event`.
    pub async fn call_streaming(
        &mut self,
        cmd: Command,
        on_event: impl FnMut(serde_json::Value),
    ) -> Result<Response> {
        // The pid keeps ids (and so audit task ids) distinct across CLI invocations.
        let id = format!("{}-{}", std::process::id(), self.next_id);
        self.next_id += 1;
        self.call_as(id, cmd, on_event).await
    }

    /// `call_streaming` with the caller's request id.
    pub async fn call_as(
        &mut self,
        id: String,
        cmd: Command,
        mut on_event: impl FnMut(serde_json::Value),
    ) -> Result<Response> {
        let req = Request { id, cmd };
        let mut out = serde_json::to_vec(&req)?;
        out.push(b'\n');
        self.w.write_all(&out).await?;
        loop {
            let line = self
                .lines
                .next_line()
                .await?
                .ok_or_else(|| anyhow!("daemon closed the connection"))?;
            let mut v: serde_json::Value = serde_json::from_str(&line)?;
            match v.get_mut("event") {
                Some(event) => on_event(event.take()),
                None => return Ok(serde_json::from_value(v)?),
            }
        }
    }
}

impl Client {
    /// The connection's halves, for a session that goes on after its first response.
    pub fn into_parts(self) -> (tokio::io::Lines<BufReader<OwnedReadHalf>>, OwnedWriteHalf) {
        (self.lines, self.w)
    }
}

/// Starts `druzhe daemon` in a new session with no stdio, so it outlives the CLI, a Ctrl-C
/// in the terminal does not reach it, and it has no controlling terminal to prompt on.
fn spawn_daemon() -> Result<()> {
    let exe = std::env::current_exe()?;
    let mut cmd = std::process::Command::new(exe);
    cmd.arg("daemon")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    detach(&mut cmd);
    cmd.spawn().context("spawn daemon")?;
    Ok(())
}

/// Runs `cmd` in its own session (`setsid`): no controlling terminal, own process group.
fn detach(cmd: &mut std::process::Command) {
    use std::os::unix::process::CommandExt;
    // SAFETY: setsid is async-signal-safe and touches no memory of the parent.
    unsafe {
        cmd.pre_exec(|| {
            if libc::setsid() == -1 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
}

/// True while process `pid` exists (a zombie or another user's process counts).
pub fn alive(pid: u64) -> bool {
    let Ok(pid) = libc::pid_t::try_from(pid) else {
        return false;
    };
    // SAFETY: signal 0 only checks that the process exists.
    let r = unsafe { libc::kill(pid, 0) };
    r == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::service::Parts;
    use crate::testkit::{FakeBrowser, Fixed, temp_dir};
    use bagent_core::Decision;
    use bagent_flow::FlowStore;
    use bagent_guard::{AuditLog, Vault};
    use std::sync::atomic::AtomicUsize;

    async fn service(paths: &Paths) -> Arc<Service> {
        let s = Service::from_parts(Parts {
            paths: paths.clone(),
            config: Config::default(),
            store: FlowStore::in_memory().await.unwrap(),
            audit: AuditLog::open(&paths.audit_log()).unwrap(),
            vault: Vault::from_toml("").unwrap(),
            confirm: Arc::new(Fixed(Decision::Deny, AtomicUsize::new(0))),
        });
        s.set_browser(Arc::new(FakeBrowser::new("https://a.test/")))
            .await;
        Arc::new(s)
    }

    /// Held by tests that fork and by the stale-socket test: on macOS a socket gets
    /// FD_CLOEXEC only after it is created, so a child forked in between inherits the
    /// listener and keeps the "stale" socket accepting connections.
    static FORKS: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    fn paths(name: &str) -> Paths {
        // Short base: Unix socket paths are limited to ~104 bytes on macOS.
        let dir = temp_dir(name);
        Paths {
            config_dir: dir.join("c"),
            data_dir: dir.join("d"),
            runtime_dir: dir.join("r"),
        }
    }

    #[tokio::test]
    async fn serves_json_lines_on_a_private_socket() {
        let p = paths("sock");
        let listener = bind(&p.socket()).await.unwrap();
        let mode = std::fs::metadata(p.socket()).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        let svc = service(&p).await;
        let server = tokio::spawn(serve(listener, svc, Duration::from_secs(60)));

        let mut c = Client::connect(&p.socket()).await.unwrap();
        let r = c.call(Command::Status).await.unwrap();
        assert!(r.success, "{r:?}");
        assert_eq!(r.id, format!("{}-1", std::process::id()));
        assert_eq!(r.data.unwrap()["connected"], true);
        let r = c
            .call(Command::FlowShow {
                name: "nope".into(),
            })
            .await
            .unwrap();
        assert!(!r.success);
        assert!(r.id.ends_with("-2"));

        c.call(Command::Shutdown).await.unwrap();
        server.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn bad_json_gets_an_error_response() {
        let p = paths("bad");
        let listener = bind(&p.socket()).await.unwrap();
        tokio::spawn(serve(listener, service(&p).await, Duration::from_secs(60)));
        let mut s = UnixStream::connect(p.socket()).await.unwrap();
        s.write_all(b"{\"id\":\"9\",\"action\":\"bogus\"}\n")
            .await
            .unwrap();
        let mut line = String::new();
        BufReader::new(s).read_line(&mut line).await.unwrap();
        let r: Response = serde_json::from_str(&line).unwrap();
        assert_eq!(r.id, "9");
        assert!(!r.success);
    }

    #[tokio::test]
    async fn the_socket_has_no_way_to_answer_a_notice() {
        // An agent on the socket can't fix a notice (add a folder or a site) itself.
        let p = paths("nofix");
        let listener = bind(&p.socket()).await.unwrap();
        tokio::spawn(serve(listener, service(&p).await, Duration::from_secs(60)));
        let s = UnixStream::connect(p.socket()).await.unwrap();
        let (r, mut w) = s.into_split();
        let mut lines = BufReader::new(r).lines();
        for line in [
            r#"{"id":"1","action":"attention_fix","notice":1}"#,
            r#"{"id":"2","action":"attention_fix","id":1}"#,
            r#"{"id":"3","action":"act","step":{"action":"attention_fix","id":1}}"#,
        ] {
            w.write_all(format!("{line}\n").as_bytes()).await.unwrap();
            let r: Response =
                serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
            assert!(!r.success, "{line}: {r:?}");
        }
        assert!(!p.config_file().exists());
    }

    #[tokio::test]
    async fn exits_when_idle() {
        let p = paths("idle");
        let listener = bind(&p.socket()).await.unwrap();
        let svc = service(&p).await;
        let done = tokio::time::timeout(
            Duration::from_secs(5),
            serve(listener, svc, Duration::from_millis(50)),
        )
        .await;
        assert!(done.is_ok(), "daemon did not exit when idle");
    }

    #[tokio::test]
    async fn a_plain_daemon_never_hands_out_its_dashboard_token_on_the_socket() {
        // The extension's gear started a dashboard in this daemon: its URL goes only to the
        // extension, never to `ui_start` or `status` callers.
        let p = paths("notoken");
        let listener = bind(&p.socket()).await.unwrap();
        let svc = service(&p).await;
        assert_eq!(svc.mode(), "daemon");
        svc.set_dashboard_url("http://127.0.0.1:3100/#token=s3cret".into());
        let server = tokio::spawn(serve(listener, svc, Duration::from_secs(60)));
        let mut c = Client::connect(&p.socket()).await.unwrap();
        let r = c.call(Command::UiStart { port: 0 }).await.unwrap();
        assert!(!r.success, "{r:?}");
        let r2 = c.call(Command::Status).await.unwrap();
        assert!(r2.success, "{r2:?}");
        for r in [r, r2] {
            let text = serde_json::to_string(&r).unwrap();
            assert!(
                !text.contains("#token") && !text.contains("s3cret"),
                "{text}"
            );
        }
        server.abort();
    }

    #[tokio::test]
    async fn an_extension_link_carries_relay_messages_and_is_not_activity() {
        let p = paths("link");
        let listener = bind(&p.socket()).await.unwrap();
        let svc = service(&p).await;
        svc.set_mode("ui");
        svc.set_dashboard_url("http://127.0.0.1:3100/#token=t".into());
        let idle = Duration::from_millis(300);
        let server = tokio::spawn(serve(listener, svc.clone(), idle));

        let s = UnixStream::connect(p.socket()).await.unwrap();
        let (r, mut w) = s.into_split();
        let mut lines = BufReader::new(r).lines();
        w.write_all(b"{\"id\":\"b\",\"action\":\"extension_link\"}\n")
            .await
            .unwrap();
        let ok: Response =
            serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
        assert!(ok.success, "{ok:?}");
        assert!(!svc.relay().is_connected());
        w.write_all(b"{\"type\":\"hello\",\"ext_version\":\"0.2.0\"}\n")
            .await
            .unwrap();
        let welcome: serde_json::Value =
            serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
        assert_eq!(
            welcome,
            serde_json::json!({"type": "welcome", "mode": "ui",
                               "dashboard_url": "http://127.0.0.1:3100/#token=t"})
        );
        assert!(svc.relay().is_connected());
        // The open link does not keep the daemon alive.
        let done = tokio::time::timeout(Duration::from_secs(5), server).await;
        assert!(done.is_ok(), "an open link held off the idle exit");
    }

    #[test]
    fn detached_children_have_no_controlling_terminal() {
        // L16: a detached daemon must not prompt on (or read from) the spawning shell.
        let _forks = FORKS.blocking_lock();
        let mut cmd = std::process::Command::new("sh");
        cmd.args([
            "-c",
            "(exec 3</dev/tty) 2>/dev/null && echo tty || echo none",
        ])
        .stdin(Stdio::null())
        .stderr(Stdio::null());
        detach(&mut cmd);
        let out = cmd.output().unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "none");
    }

    #[test]
    fn alive_tracks_process_exit() {
        let _forks = FORKS.blocking_lock();
        let mut child = std::process::Command::new("sleep")
            .arg("30")
            .spawn()
            .unwrap();
        let pid = u64::from(child.id());
        assert!(alive(pid));
        child.kill().unwrap();
        child.wait().unwrap();
        assert!(!alive(pid));
    }

    #[tokio::test]
    async fn refuses_second_daemon_and_replaces_stale_socket() {
        let _forks = FORKS.lock().await;
        let p = paths("twice");
        let live = bind(&p.socket()).await.unwrap();
        assert!(bind(&p.socket()).await.is_err());
        drop(live);
        // The file is left behind, as after a crash.
        assert!(p.socket().exists());
        bind(&p.socket()).await.unwrap();
    }
}
