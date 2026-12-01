//! The daemon process: a Unix socket (0600) speaking the JSON-lines API, a pid file, and
//! an idle exit. Clients autostart it as a detached `bagent daemon` when the socket is dead.

use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixListener;
use tokio::net::UnixStream;
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};
use tokio::sync::mpsc;

use crate::api::{Command, Request, Response};
use crate::config::{Config, Paths};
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
        serve(listener, svc, idle).await
    }
    .await;
    let _ = std::fs::remove_file(paths.socket());
    let _ = std::fs::remove_file(&pid_file);
    tracing::info!("daemon stopped");
    result
}

fn init_logging(path: &Path) -> Result<()> {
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
    let inflight = Arc::new(AtomicUsize::new(0));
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
                if inflight.load(Ordering::SeqCst) == 0 && svc.idle_for() >= idle {
                    tracing::info!("idle for {idle:?}, exiting");
                    return Ok(());
                }
            }
        }
    }
}

async fn handle_conn(
    stream: UnixStream,
    svc: Arc<Service>,
    inflight: Arc<AtomicUsize>,
) -> Result<()> {
    let (r, mut w) = stream.into_split();
    let mut lines = BufReader::new(r).lines();
    while let Some(line) = lines.next_line().await? {
        if line.trim().is_empty() {
            continue;
        }
        let resp = match serde_json::from_str::<Request>(&line) {
            Ok(req) => {
                inflight.fetch_add(1, Ordering::SeqCst);
                let resp = handle_streaming(&svc, req, &mut w).await;
                inflight.fetch_sub(1, Ordering::SeqCst);
                resp?
            }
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
        mut on_event: impl FnMut(serde_json::Value),
    ) -> Result<Response> {
        // The pid keeps ids (and so audit task ids) distinct across CLI invocations.
        let req = Request {
            id: format!("{}-{}", std::process::id(), self.next_id),
            cmd,
        };
        self.next_id += 1;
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

/// Starts `bagent daemon` in its own process group with no stdio, so it outlives the CLI
/// and a Ctrl-C in the terminal does not reach it.
fn spawn_daemon() -> Result<()> {
    use std::os::unix::process::CommandExt;
    let exe = std::env::current_exe()?;
    std::process::Command::new(exe)
        .arg("daemon")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
        .context("spawn daemon")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::guarded::tests::{FakeBrowser, Fixed, temp_dir};
    use crate::service::Parts;
    use bagent_core::Decision;
    use bagent_flow::FlowStore;
    use bagent_guard::{AuditLog, Vault};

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
    async fn refuses_second_daemon_and_replaces_stale_socket() {
        let p = paths("twice");
        let live = bind(&p.socket()).await.unwrap();
        assert!(bind(&p.socket()).await.is_err());
        drop(live);
        // The file is left behind, as after a crash.
        assert!(p.socket().exists());
        bind(&p.socket()).await.unwrap();
    }
}
