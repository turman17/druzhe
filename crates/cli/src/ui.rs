//! `druzhe ui`: the dashboard (ADR 0008). Whichever process holds the socket serves it: `bagent
//! ui` runs the daemon in this process with a loopback HTTP server next to the socket, and
//! while `druzhe mcp` holds the socket it asks that process to serve it (`ui_start`), so the
//! dashboard, the CLI and MCP share one Chrome connection. Every request needs the right
//! `Host`; `/api` also needs the Bearer token (kept 0600 in the runtime dir so a taking-over
//! `druzhe mcp` can reuse it), and writes a same-origin `Origin`. The JSON API is specified
//! in docs/api.md.

mod agents;
mod runs;
pub(crate) mod settings;
#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::convert::Infallible;
use std::io::{Read, Seek, SeekFrom};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use axum::body::Bytes;
use axum::extract::{Path, Query, Request as HttpRequest, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, Uri, header};
use axum::middleware::{self, Next};
use axum::response::sse::{Event as SseEvent, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use bagent_core::relay::Remember;
use bagent_core::{Decision, Flow};
use bagent_flow::FlowStore;
use bagent_guard::{AuditEntry, ToolTiming};
use rust_embed::RustEmbed;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use tokio::sync::{broadcast, mpsc};

use crate::api::{Command, Request};
use crate::config::{Config, Paths};
use crate::confirm::Ticket;
use crate::daemon::{self, Client};
use crate::record::{self, Live};
use crate::service::Service;
use crate::{lock, now_ms};
use runs::{AuditQuery, RunStatus, Runs};

/// Same policy as the `<meta>` tag in webui/src/index.html.
const CSP: &str = "default-src 'self'; connect-src 'self'; img-src 'self' data: blob:; style-src 'self'; font-src 'self'";
const TICK: Duration = Duration::from_millis(250);
const CONNECTION_POLL: Duration = Duration::from_secs(2);
/// A frame counts as a run's screenshot up to this long after the run ended.
const SHOT_GRACE_MS: u64 = 5_000;

#[derive(RustEmbed)]
#[folder = "../../webui/dist/"]
struct Assets;

#[derive(Debug, Clone)]
struct Event {
    name: &'static str,
    data: Value,
}

struct Pending {
    view: Value,
    run_id: Option<String>,
    asked: Instant,
    reply: Ticket,
}

#[derive(Default)]
struct Tail {
    offset: u64,
    partial: Vec<u8>,
}

/// Dashboard state, shared by the HTTP handlers and the background workers.
pub struct Ui {
    svc: Arc<Service>,
    store: FlowStore,
    token: String,
    hosts: [String; 2],
    origins: [String; 2],
    runs: Mutex<Runs>,
    tail: Mutex<Tail>,
    /// Run statuses as last sent, to send `run_status` when one changes by itself.
    sent: Mutex<HashMap<String, RunStatus>>,
    pending: Mutex<BTreeMap<u64, Pending>>,
    next_confirm: Mutex<u64>,
    events: broadcast::Sender<Event>,
    /// Screencast of the attached tab, running only while a live view watches.
    live: Arc<Live>,
    /// Where `/api/agents` looks and what it runs: this process's HOME and PATH. None (in
    /// tests, until one is set) refuses the routes, so no test reaches the real configs.
    agent_env: Mutex<Option<crate::agents::Env>>,
}

#[derive(Debug)]
struct ApiError(StatusCode, String);

impl ApiError {
    fn bad(msg: impl Into<String>) -> Self {
        Self(StatusCode::BAD_REQUEST, msg.into())
    }

    fn not_found(what: &str) -> Self {
        Self(StatusCode::NOT_FOUND, format!("no {what}"))
    }
}

impl From<anyhow::Error> for ApiError {
    fn from(e: anyhow::Error) -> Self {
        Self(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}"))
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.0, Json(json!({"error": self.1}))).into_response()
    }
}

type ApiResult = std::result::Result<Json<Value>, ApiError>;

fn parse<T: DeserializeOwned>(body: &Bytes) -> std::result::Result<T, ApiError> {
    serde_json::from_slice(body).map_err(|e| ApiError::bad(format!("bad body: {e}")))
}

impl Ui {
    /// `port` is where the server listens; only that port is accepted in `Host` and `Origin`.
    pub fn new(svc: Arc<Service>, store: FlowStore, token: String, port: u16) -> Arc<Self> {
        let live = svc.live();
        let ui = Self::with_live(svc, store, token, port, live);
        match crate::agents::Env::from_process() {
            Ok(env) => *lock(&ui.agent_env) = Some(env),
            Err(e) => tracing::warn!("agent setup unavailable: {e:#}"),
        }
        ui
    }

    fn with_live(
        svc: Arc<Service>,
        store: FlowStore,
        token: String,
        port: u16,
        live: Arc<Live>,
    ) -> Arc<Self> {
        let (events, _) = broadcast::channel(256);
        let ui = Arc::new(Self {
            svc,
            store,
            token,
            hosts: [format!("127.0.0.1:{port}"), format!("localhost:{port}")],
            origins: [
                format!("http://127.0.0.1:{port}"),
                format!("http://localhost:{port}"),
            ],
            runs: Mutex::default(),
            tail: Mutex::default(),
            sent: Mutex::default(),
            pending: Mutex::default(),
            next_confirm: Mutex::new(0),
            events,
            live,
            agent_env: Mutex::default(),
        });
        ui.ingest_audit();
        ui.mark_sent();
        ui
    }

    pub fn router(self: &Arc<Self>) -> Router {
        Router::new()
            .route("/api/status", get(status))
            .route("/api/runs", get(runs_list))
            .route("/api/runs/current", get(run_current))
            .route("/api/runs/current/screencast", get(screencast))
            .route("/api/runs/{id}", get(run_get))
            .route("/api/runs/{id}/stop", post(run_stop))
            .route("/api/runs/{id}/screenshot", get(screenshot))
            .route("/api/runs/{id}/recording", get(recording))
            .route("/api/confirmations", get(confirmations))
            .route("/api/confirmations/{id}", post(decide))
            .route("/api/flows", get(flows))
            .route("/api/flows/import", post(flow_import))
            .route("/api/flows/{id}", get(flow_get).delete(flow_delete))
            .route("/api/flows/{id}/vars", put(flow_vars))
            .route("/api/flows/{id}/export", get(flow_export))
            .route("/api/flows/{id}/run", post(flow_run))
            .route("/api/flows/{id}/schedule", put(flow_schedule))
            .route("/api/recaps", get(recaps))
            .route("/api/stop", post(stop))
            .route("/api/audit", get(audit))
            .route("/api/learned", get(learned))
            .route("/api/learned/{key}", axum::routing::delete(learned_forget))
            .route("/api/usage", get(usage))
            .route("/api/overview", get(overview))
            .route("/api/settings", get(settings_get).put(settings_put))
            .route("/api/updates", get(updates_get))
            .route("/api/updates/check", post(updates_check))
            .route("/api/updates/install", post(updates_install))
            .route("/api/profile", get(profile_keys))
            .route(
                "/api/profile/{key}",
                get(profile_show).put(profile_put).delete(profile_delete),
            )
            .route("/api/connection", get(connection_get).put(connection_put))
            .route("/api/connection/tabs/{id}/attach", post(attach))
            .route("/api/connection/tabs/{id}/release", post(release))
            .route("/api/attention", get(attention))
            .route("/api/attention/{id}/fix", post(attention_fix))
            .route("/api/attention/{id}/decline", post(attention_decline))
            .route("/api/agents", get(agents::agents_get))
            .route("/api/agents/connect", post(agents::agents_connect))
            .route("/api/agents/disconnect", post(agents::agents_disconnect))
            .route("/api/events", get(events))
            .route("/api/{*rest}", axum::routing::any(api_not_found))
            .fallback(static_file)
            .layer(middleware::from_fn_with_state(self.clone(), guard))
            .with_state(self.clone())
    }

    /// Starts the workers: confirmation intake, the audit tail, expiry and connection polling.
    pub fn spawn_workers(self: &Arc<Self>, confirms: Option<mpsc::UnboundedReceiver<Ticket>>) {
        if let Some(mut rx) = confirms {
            let ui = Arc::downgrade(self);
            tokio::spawn(async move {
                while let Some(t) = rx.recv().await {
                    let Some(this) = ui.upgrade() else { return };
                    // Answered elsewhere (popup, dialog, MCP): leave the list at once.
                    let ended = t.withdrawn();
                    let ui = ui.clone();
                    tokio::spawn(async move {
                        ended.await;
                        if let Some(ui) = ui.upgrade() {
                            ui.expire_confirms();
                        }
                    });
                    this.queue_confirm(t);
                }
            });
        }
        // Steps and recaps as the side panel gets them.
        let mut activity = self.svc.activity().subscribe();
        let ui = Arc::downgrade(self);
        tokio::spawn(async move {
            loop {
                match activity.recv().await {
                    Ok((name, data)) => match ui.upgrade() {
                        Some(ui) => ui.emit(name, data),
                        None => return,
                    },
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => return,
                }
            }
        });
        let mut raised = self.svc.attention().subscribe();
        let ui = Arc::downgrade(self);
        tokio::spawn(async move {
            loop {
                match raised.recv().await {
                    Ok((name, item)) => match ui.upgrade() {
                        Some(ui) => ui.emit(name, item),
                        None => return,
                    },
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => return,
                }
            }
        });
        let ui = Arc::downgrade(self);
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(TICK);
            let mut last_conn: Option<(Value, Instant)> = None;
            loop {
                tick.tick().await;
                let Some(ui) = ui.upgrade() else { return };
                ui.ingest_audit();
                ui.expire_confirms();
                ui.send_status_changes();
                if last_conn
                    .as_ref()
                    .is_none_or(|(_, at)| at.elapsed() >= CONNECTION_POLL)
                {
                    let key = ui.connection_key().await;
                    if last_conn.as_ref().is_some_and(|(k, _)| *k != key) {
                        let c = ui.connection().await;
                        ui.emit("connection", c);
                    }
                    last_conn = Some((key, Instant::now()));
                }
            }
        });
    }

    fn emit(&self, name: &'static str, data: Value) {
        // No subscriber is fine.
        let _ = self.events.send(Event { name, data });
    }

    fn waiting(&self) -> HashSet<String> {
        lock(&self.pending)
            .values()
            .filter_map(|p| p.run_id.clone())
            .collect()
    }

    fn mark_sent(&self) {
        let st = lock(&self.runs).statuses(now_ms(), &self.waiting());
        *lock(&self.sent) = st.into_iter().collect();
    }

    fn run_status_event(&self, run_id: &str) -> Option<Value> {
        let s = lock(&self.runs).summary(run_id, now_ms(), &self.waiting())?;
        Some(json!({"run_id": run_id, "status": s["status"], "totals": s["totals"]}))
    }

    /// Sends `run_status` for runs whose status changed since last sent (idle end, a
    /// confirmation arriving or resolving, a finish).
    fn send_status_changes(&self) {
        let waiting = self.waiting();
        let now = lock(&self.runs).statuses(now_ms(), &waiting);
        let changed: Vec<String> = {
            let mut sent = lock(&self.sent);
            now.into_iter()
                .filter_map(|(id, st)| {
                    (sent.get(&id) != Some(&st)).then(|| {
                        sent.insert(id.clone(), st);
                        id
                    })
                })
                .collect()
        };
        for id in changed {
            if let Some(ev) = self.run_status_event(&id) {
                self.emit("run_status", ev);
            }
        }
    }

    /// Reads new lines of audit.jsonl into `runs` and sends each as a `run_step`.
    fn ingest_audit(&self) {
        let path = self.svc.paths.audit_log();
        let mut tail = lock(&self.tail);
        let Ok(mut f) = std::fs::File::open(&path) else {
            return;
        };
        let len = f.metadata().map_or(0, |m| m.len());
        let mut runs = lock(&self.runs);
        if len < tail.offset {
            // Rotated or truncated: start over.
            *tail = Tail::default();
            runs.clear();
        }
        if len == tail.offset || f.seek(SeekFrom::Start(tail.offset)).is_err() {
            return;
        }
        let mut buf = Vec::new();
        if f.read_to_end(&mut buf).is_err() {
            return;
        }
        tail.offset += buf.len() as u64;
        tail.partial.extend_from_slice(&buf);
        let Some(end) = tail.partial.iter().rposition(|&b| b == b'\n') else {
            return;
        };
        let complete: Vec<u8> = tail.partial.drain(..=end).collect();
        drop(tail);
        let mut steps = Vec::new();
        for line in complete.split(|&b| b == b'\n').filter(|l| !l.is_empty()) {
            let n = runs.len();
            let run = match serde_json::from_slice::<AuditEntry>(line) {
                // The outcome line that follows is the step.
                Ok(e) if e.attempt => {
                    runs.attempt(&e);
                    continue;
                }
                Ok(e) => runs.push(e),
                Err(e) => match serde_json::from_slice::<ToolTiming>(line) {
                    Ok(t) => runs.push_tool(t),
                    Err(_) => {
                        tracing::warn!("audit line skipped: {e}");
                        continue;
                    }
                },
            };
            steps.push((runs.run_id(run).to_string(), runs.step(n)));
        }
        drop(runs);
        for (run_id, step) in steps {
            self.emit("run_step", json!({"run_id": run_id, "step": step}));
        }
        self.send_status_changes();
    }

    fn queue_confirm(&self, p: Ticket) {
        let waiting = self.waiting();
        let run_id = lock(&self.runs).run_for_confirm(&p.req, now_ms(), &waiting);
        let id = {
            let mut n = lock(&self.next_confirm);
            *n += 1;
            *n
        };
        let view = runs::confirmation_view(
            &format!("c-{id}"),
            run_id.as_deref(),
            &p.req,
            now_ms() / 1000,
        );
        lock(&self.pending).insert(
            id,
            Pending {
                view: view.clone(),
                run_id,
                asked: Instant::now(),
                reply: p,
            },
        );
        self.emit("confirmation", view);
        self.send_status_changes();
    }

    /// Answers a pending confirmation; false if it is not pending (any more). `remember`
    /// keeps the user's choice for the element on this site.
    fn resolve(&self, id: &str, d: Decision, remember: Option<Remember>) -> bool {
        let n = id.strip_prefix("c-").and_then(|n| n.parse::<u64>().ok());
        let Some(p) = n.and_then(|n| lock(&self.pending).remove(&n)) else {
            return false;
        };
        if !p.reply.respond_remembering(d, remember) {
            self.emit(
                "confirmation_resolved",
                json!({"id": id, "decision": "withdrawn"}),
            );
            return false;
        }
        let decision = if d == Decision::Approve {
            "approve"
        } else {
            "deny"
        };
        self.emit(
            "confirmation_resolved",
            json!({"id": id, "decision": decision}),
        );
        self.send_status_changes();
        true
    }

    /// Drops what nobody waits for any more: the guard's own timeout already denied it, or
    /// its run was stopped (withdrawn).
    fn expire_confirms(&self) {
        let timeout = Duration::from_secs(self.svc.config.guard.confirm_timeout_secs);
        let gone: Vec<(u64, &str)> = lock(&self.pending)
            .iter()
            .filter_map(|(n, p)| {
                if p.reply.is_withdrawn() {
                    Some((*n, "withdrawn"))
                } else {
                    (p.asked.elapsed() >= timeout).then_some((*n, "expired"))
                }
            })
            .collect();
        for (n, decision) in gone {
            if lock(&self.pending).remove(&n).is_some() {
                self.emit(
                    "confirmation_resolved",
                    json!({"id": format!("c-{n}"), "decision": decision}),
                );
            }
        }
    }

    /// The newest screencast frame if it arrived during run `id` (or just after it ended).
    fn shot_of(&self, id: &str) -> Option<record::Frame> {
        let run = lock(&self.runs).summary(id, now_ms(), &self.waiting())?;
        let (frame, at) = self.live.latest()?;
        let started = run["started_at"].as_u64()? * 1000;
        let ended = run["ended_at"].as_u64().map(|t| t * 1000 + SHOT_GRACE_MS);
        (at >= started && ended.is_none_or(|e| at <= e)).then_some(frame)
    }

    /// A run's detail with `has_screenshot` filled in.
    fn detail(&self, id: &str) -> Option<Value> {
        let mut v = lock(&self.runs).detail(id, now_ms(), &self.waiting())?;
        v["has_screenshot"] = json!(self.shot_of(id).is_some());
        Some(v)
    }

    async fn call(&self, cmd: Command) -> std::result::Result<Value, ApiError> {
        self.call_as(String::new(), cmd).await
    }

    /// `call` under a request id; a flow run uses it as its run id, so Stop can cancel it.
    async fn call_as(&self, id: String, cmd: Command) -> std::result::Result<Value, ApiError> {
        let r = self.svc.handle(Request { id, cmd }).await;
        if r.success {
            Ok(r.data.unwrap_or(Value::Null))
        } else {
            Err(ApiError::bad(
                r.error.unwrap_or_else(|| "request failed".into()),
            ))
        }
    }

    fn config(&self) -> Result<Config> {
        Config::load(&self.svc.paths.config_file())
    }

    async fn connection_key(&self) -> Value {
        let s = self.call(Command::Status).await.unwrap_or_default();
        json!([s["connected"], s["transport"], s["tab"], s["extension"]])
    }

    async fn connection(&self) -> Value {
        let s = self.call(Command::Status).await.unwrap_or_default();
        let connected = s["connected"] == true;
        let config = self.config().unwrap_or_else(|_| self.svc.config.clone());
        let mode = settings::connection_mode(&config);
        // The Chrome mode is read at startup: a saved change applies after a restart.
        let restart = config.chrome.mode != self.svc.config.chrome.mode;
        let extension = &s["extension"];
        let linked = extension["connected"] == true;
        let status = if connected || linked {
            "connected"
        } else if mode != "extension" {
            "disconnected"
        } else if extension["host_installed"] == true {
            "waiting"
        } else {
            "not_set_up"
        };
        // Only list tabs on a live connection: listing would otherwise connect (and make
        // Chrome ask the user to Allow). A bare extension link lists without attaching.
        let tabs: Vec<Value> = if connected {
            let t = self.call(Command::Tabs).await.unwrap_or_default();
            t["tabs"].as_array().cloned().unwrap_or_default()
        } else if linked {
            self.svc
                .relay()
                .list_tabs()
                .await
                .unwrap_or_default()
                .into_iter()
                .map(|t| json!(crate::connect::Tab::from(t)))
                .filter(|t| !self.svc.fences(t["url"].as_str().unwrap_or_default()))
                .collect()
        } else {
            Vec::new()
        };
        let tabs: Vec<Value> = tabs
            .iter()
            .map(|t| json!({"id": t["id"], "url": t["url"], "title": t["title"], "active": t["active"], "owner": t["owner"]}))
            .collect();
        let chrome = (s["transport"] == "direct").then(
            || json!({"version": s["chrome"]["version"], "endpoint": s["chrome"]["endpoint"]}),
        );
        let mut v = json!({
            "mode": mode,
            "status": status,
            "chrome": chrome,
            "extension": extension,
            "tabs": tabs,
        });
        if restart {
            v["restart_required"] = json!(true);
        }
        v
    }

    fn vars_file(&self) -> PathBuf {
        self.svc.paths.flow_vars()
    }

    fn var_defaults(&self) -> HashMap<String, BTreeMap<String, String>> {
        std::fs::read(self.vars_file())
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }

    fn save_var_defaults(&self, all: &HashMap<String, BTreeMap<String, String>>) -> Result<()> {
        let path = self.vars_file();
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_vec_pretty(all)?)?;
        std::fs::rename(&tmp, &path)?;
        Ok(())
    }

    async fn flow(&self, id: &str) -> std::result::Result<Flow, ApiError> {
        self.store
            .get(id)
            .await
            .map_err(anyhow::Error::from)?
            .ok_or_else(|| ApiError::not_found("such flow"))
    }

    async fn flow_summary(&self, f: &Flow) -> Result<Value> {
        let runs = self.store.runs(&f.id).await?;
        Ok(json!({
            "id": f.id,
            "name": f.name,
            "version": f.version,
            "url_patterns": f.url_patterns,
            "vars": f.vars,
            "step_count": f.steps.len(),
            "schedule": self.schedule(&f.name),
            "runs": runs.len(),
            "last_run_at": runs.iter().map(|r| r.started_at).max(),
            "updated_at": f.updated_at,
        }))
    }

    async fn flow_detail(&self, f: &Flow) -> Result<Value> {
        // Steps are versioned but not timestamped: v1 is the recording, the latest the last patch.
        let versions: Vec<Value> = (1..=f.version)
            .rev()
            .map(|v| {
                let (at, change) = if v == 1 {
                    (f.created_at, "recorded")
                } else {
                    (f.updated_at, "patched")
                };
                json!({"version": v, "updated_at": at, "change": change})
            })
            .collect();
        let summary = self.flow_summary(f).await?;
        Ok(json!({
            "flow": f,
            "var_defaults": self.var_defaults().remove(&f.id).unwrap_or_default(),
            "versions": versions,
            "runs": summary["runs"],
            "last_run_at": summary["last_run_at"],
            "schedule": summary["schedule"],
        }))
    }

    /// Flow `name`'s schedule as written, e.g. `daily 09:00`.
    fn schedule(&self, name: &str) -> Option<String> {
        bagent_flow::schedule::load(&self.svc.schedules_file())
            .ok()?
            .get(name)
            .map(ToString::to_string)
    }
}

fn header_str(h: &HeaderMap, name: header::HeaderName) -> &str {
    h.get(name).and_then(|v| v.to_str().ok()).unwrap_or("")
}

/// Constant-time, so the token cannot be guessed byte by byte from response timing.
fn same(a: &str, b: &str) -> bool {
    a.len() == b.len()
        && a.bytes()
            .zip(b.bytes())
            .fold(0, |acc, (x, y)| acc | (x ^ y))
            == 0
}

fn deny(code: StatusCode, msg: &str) -> Response {
    (code, Json(json!({"error": msg}))).into_response()
}

async fn guard(State(ui): State<Arc<Ui>>, req: HttpRequest, next: Next) -> Response {
    let h = req.headers();
    // An exact Host defeats DNS rebinding; static files are checked too.
    let host = header_str(h, header::HOST);
    if !ui.hosts.iter().any(|ok| ok == host) {
        return deny(StatusCode::FORBIDDEN, "bad host");
    }
    let api = req.uri().path().starts_with("/api/");
    if api {
        let auth = header_str(h, header::AUTHORIZATION);
        if !auth
            .strip_prefix("Bearer ")
            .is_some_and(|t| same(t, &ui.token))
        {
            return deny(StatusCode::UNAUTHORIZED, "missing or stale token");
        }
        let write = !matches!(*req.method(), Method::GET | Method::HEAD);
        let origin = header_str(h, header::ORIGIN);
        if write && !ui.origins.iter().any(|ok| ok == origin) {
            return deny(StatusCode::FORBIDDEN, "bad origin");
        }
    }
    let mut resp = next.run(req).await;
    let h = resp.headers_mut();
    h.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(CSP),
    );
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    h.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    h.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    if api {
        h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    }
    resp
}

async fn static_file(uri: Uri) -> Response {
    let path = match uri.path().trim_start_matches('/') {
        "" => "index.html",
        p => p,
    };
    match Assets::get(path) {
        Some(f) => (
            [
                (header::CONTENT_TYPE, mime_for(path)),
                // A restarted daemon must not run against a stale cached app.js.
                (header::CACHE_CONTROL, "no-cache"),
            ],
            f.data.into_owned(),
        )
            .into_response(),
        None => (StatusCode::NOT_FOUND, "not found").into_response(),
    }
}

fn mime_for(path: &str) -> &'static str {
    match path.rsplit('.').next() {
        Some("html") => "text/html; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("js") => "application/javascript; charset=utf-8",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("json") => "application/json",
        Some("woff2") => "font/woff2",
        Some("txt") => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

async fn api_not_found() -> ApiError {
    ApiError::not_found("such endpoint")
}

async fn status(State(ui): State<Arc<Ui>>) -> ApiResult {
    let conn = ui.connection_key().await;
    let waiting = ui.waiting();
    let run = {
        let runs = lock(&ui.runs);
        let now = now_ms();
        runs.current(now, &waiting)
            .and_then(|id| runs.summary(&id, now, &waiting))
    };
    let status = if conn[0] == true {
        "connected"
    } else {
        "disconnected"
    };
    Ok(Json(json!({
        "version": env!("CARGO_PKG_VERSION"),
        "connection": status,
        "run": run,
        "pending_confirmations": lock(&ui.pending).len(),
    })))
}

#[derive(Deserialize)]
struct Limit {
    limit: Option<usize>,
}

async fn runs_list(State(ui): State<Arc<Ui>>, Query(q): Query<Limit>) -> ApiResult {
    let list = lock(&ui.runs).summaries(q.limit.unwrap_or(20), now_ms(), &ui.waiting());
    Ok(Json(json!(list)))
}

async fn run_current(State(ui): State<Arc<Ui>>) -> ApiResult {
    let id = lock(&ui.runs).current(now_ms(), &ui.waiting());
    let run = id.and_then(|id| ui.detail(&id));
    Ok(Json(json!({"run": run})))
}

async fn run_get(State(ui): State<Arc<Ui>>, Path(id): Path<String>) -> ApiResult {
    ui.detail(&id)
        .map(Json)
        .ok_or_else(|| ApiError::not_found("such run"))
}

/// Denies the run's pending confirmations and cancels its daemon run (a replay or `bagent
/// run`) before the next step, then ends it. 409 when there was nothing to stop: host
/// actions have no daemon run, and the host decides when they end.
async fn run_stop(State(ui): State<Arc<Ui>>, Path(id): Path<String>) -> ApiResult {
    let waiting = ui.waiting();
    let (live, daemon_run) = {
        let runs = lock(&ui.runs);
        let st = runs
            .run_status(&id, now_ms(), &waiting)
            .ok_or_else(|| ApiError::not_found("such run"))?;
        (st.is_live(), runs.daemon_run(&id))
    };
    if live {
        let cancelled = daemon_run.is_some_and(|d| ui.svc.cancel_run(&d));
        let ids: Vec<String> = lock(&ui.pending)
            .values()
            .filter(|p| p.run_id.as_deref() == Some(id.as_str()))
            .filter_map(|p| p.view["id"].as_str().map(String::from))
            .collect();
        let denied = ids
            .iter()
            .filter(|c| ui.resolve(c, Decision::Deny, None))
            .count();
        if !cancelled && denied == 0 {
            return Err(ApiError(
                StatusCode::CONFLICT,
                "nothing to stop: no replay or task of this run is in flight (host actions end \
                 when the host stops)"
                    .into(),
            ));
        }
        lock(&ui.runs).finish(
            &id,
            RunStatus::Stopped,
            Some("stopped from the dashboard".into()),
            now_ms(),
        );
        ui.send_status_changes();
    }
    run_get(State(ui), Path(id)).await
}

async fn screenshot(
    State(ui): State<Arc<Ui>>,
    Path(id): Path<String>,
) -> std::result::Result<Response, ApiError> {
    let frame = ui
        .shot_of(&id)
        .ok_or_else(|| ApiError::not_found("screenshot"))?;
    let jpeg = record::frame_jpeg(&frame)?;
    Ok(([(header::CONTENT_TYPE, "image/jpeg")], jpeg).into_response())
}

async fn recording(
    State(ui): State<Arc<Ui>>,
    Path(id): Path<String>,
) -> std::result::Result<Response, ApiError> {
    // GIFs are named by the daemon's run id; an id the dashboard doesn't know is taken as one.
    let file = lock(&ui.runs).daemon_run(&id).unwrap_or(id);
    let path =
        record::recording_path(ui.live.dir(), &file).map_err(|e| ApiError::bad(e.to_string()))?;
    let gif = std::fs::read(&path).map_err(|_| ApiError::not_found("recording"))?;
    Ok(([(header::CONTENT_TYPE, "image/gif")], gif).into_response())
}

/// Live frames of the attached tab as `frame` events (`{ jpeg, width, height, at }`, `jpeg`
/// base64). The screencast runs while at least one stream is open; a slow client skips frames.
async fn screencast(State(ui): State<Arc<Ui>>) -> impl IntoResponse {
    let viewer = ui.live.subscribe();
    let first = ui.live.latest().map(|(f, _)| f);
    let frame_event = |f: record::Frame| {
        let data =
            json!({"jpeg": &*f.jpeg_b64, "width": f.width, "height": f.height, "at": now_ms()});
        Ok::<_, Infallible>(SseEvent::default().event("frame").data(data.to_string()))
    };
    // A still page sends no new frame, so a new viewer starts from the newest one.
    let head = futures_util::stream::iter(first.map(frame_event));
    let tail = futures_util::stream::unfold(viewer, move |mut v| async move {
        loop {
            match v.frames.recv().await {
                Ok(f) => return Some((frame_event(f), v)),
                Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(broadcast::error::RecvError::Closed) => return None,
            }
        }
    });
    Sse::new(futures_util::StreamExt::chain(head, tail)).keep_alive(
        KeepAlive::new()
            .interval(Duration::from_secs(15))
            .text("ping"),
    )
}

async fn confirmations(State(ui): State<Arc<Ui>>) -> ApiResult {
    ui.expire_confirms();
    let list: Vec<Value> = lock(&ui.pending).values().map(|p| p.view.clone()).collect();
    Ok(Json(json!(list)))
}

#[derive(Deserialize)]
struct DecideBody {
    decision: String,
    /// "allow" (always allow on this site) or "ask" (always ask).
    #[serde(default)]
    remember: Option<Remember>,
}

async fn decide(State(ui): State<Arc<Ui>>, Path(id): Path<String>, body: Bytes) -> ApiResult {
    let b: DecideBody = parse(&body)?;
    let d = match b.decision.as_str() {
        "approve" => Decision::Approve,
        "deny" => Decision::Deny,
        other => {
            return Err(ApiError::bad(format!(
                "decision must be approve or deny, got {other:?}"
            )));
        }
    };
    if !ui.resolve(&id, d, b.remember) {
        return Err(ApiError::not_found("pending confirmation with that id"));
    }
    Ok(Json(json!({"id": id, "decision": b.decision})))
}

/// Remembered buttons: site, button, what it did, the user's choice.
async fn learned(State(ui): State<Arc<Ui>>) -> ApiResult {
    Ok(Json(json!(ui.svc.learned().list())))
}

async fn learned_forget(State(ui): State<Arc<Ui>>, Path(key): Path<String>) -> ApiResult {
    if !ui.svc.learned().forget(&key).map_err(anyhow::Error::from)? {
        return Err(ApiError::not_found("remembered button with that key"));
    }
    Ok(Json(json!({"key": key})))
}

async fn flows(State(ui): State<Arc<Ui>>) -> ApiResult {
    let mut out = Vec::new();
    for f in ui.store.list().await.map_err(anyhow::Error::from)? {
        out.push(ui.flow_summary(&f).await?);
    }
    Ok(Json(json!(out)))
}

async fn flow_get(State(ui): State<Arc<Ui>>, Path(id): Path<String>) -> ApiResult {
    let f = ui.flow(&id).await?;
    Ok(Json(ui.flow_detail(&f).await?))
}

#[derive(Deserialize)]
struct VarsBody {
    defaults: BTreeMap<String, String>,
}

async fn flow_vars(State(ui): State<Arc<Ui>>, Path(id): Path<String>, body: Bytes) -> ApiResult {
    let b: VarsBody = parse(&body)?;
    let f = ui.flow(&id).await?;
    if let Some(name) = b.defaults.keys().find(|k| !f.vars.contains(k)) {
        return Err(ApiError::bad(format!("flow has no var {name:?}")));
    }
    let mut all = ui.var_defaults();
    all.insert(f.id.clone(), b.defaults);
    ui.save_var_defaults(&all)?;
    Ok(Json(ui.flow_detail(&f).await?))
}

#[derive(Deserialize)]
struct ScheduleBody {
    /// `hourly`, `daily HH:MM`, or null to clear.
    schedule: Option<String>,
}

/// Sets or clears a flow's schedule in `flows.toml`; the daemon runs it with zero model calls.
async fn flow_schedule(
    State(ui): State<Arc<Ui>>,
    Path(id): Path<String>,
    body: Bytes,
) -> ApiResult {
    let b: ScheduleBody = parse(&body)?;
    let schedule = match b.schedule.as_deref().map(str::trim) {
        None | Some("") => None,
        Some(s) => Some(s.parse::<bagent_flow::Schedule>().map_err(ApiError::bad)?),
    };
    let f = ui.flow(&id).await?;
    bagent_flow::schedule::save(&ui.svc.schedules_file(), &f.name, schedule)
        .map_err(|e| ApiError::from(anyhow::anyhow!(e)))?;
    Ok(Json(ui.flow_detail(&f).await?))
}

/// Recaps of the last finished tasks, newest first.
async fn recaps(State(ui): State<Arc<Ui>>) -> Json<Value> {
    Json(json!({"recaps": ui.svc.activity().recaps()}))
}

/// Stops the current task, whoever drives it: like the side panel's or the dock's Stop.
async fn stop(State(ui): State<Arc<Ui>>) -> Json<Value> {
    ui.svc.activity().stop();
    Json(json!({"stopped": true}))
}

async fn flow_delete(State(ui): State<Arc<Ui>>, Path(id): Path<String>) -> ApiResult {
    let f = ui.flow(&id).await?;
    ui.store.delete(&f.id).await.map_err(anyhow::Error::from)?;
    let mut all = ui.var_defaults();
    if all.remove(&f.id).is_some() {
        ui.save_var_defaults(&all)?;
    }
    Ok(Json(json!({"id": f.id})))
}

async fn flow_export(State(ui): State<Arc<Ui>>, Path(id): Path<String>) -> ApiResult {
    Ok(Json(json!(ui.flow(&id).await?)))
}

async fn flow_import(State(ui): State<Arc<Ui>>, body: Bytes) -> ApiResult {
    let f: Flow = parse(&body)?;
    let store_err = |e: bagent_flow::StoreError| ApiError::from(anyhow::Error::from(e));
    if ui.store.get(&f.id).await.map_err(store_err)?.is_some()
        || ui
            .store
            .by_name(&f.name)
            .await
            .map_err(store_err)?
            .is_some()
    {
        return Err(ApiError(
            StatusCode::CONFLICT,
            format!("a flow with id {:?} or name {:?} exists", f.id, f.name),
        ));
    }
    let json = serde_json::to_string(&f).map_err(anyhow::Error::from)?;
    let f = ui
        .store
        .import_json(&json)
        .await
        .map_err(|e| ApiError::bad(e.to_string()))?;
    Ok(Json(ui.flow_summary(&f).await?))
}

#[derive(Deserialize, Default)]
struct RunBody {
    #[serde(default)]
    vars: BTreeMap<String, String>,
}

/// Starts a replay and returns its run id at once; progress arrives as events.
async fn flow_run(State(ui): State<Arc<Ui>>, Path(id): Path<String>, body: Bytes) -> ApiResult {
    let b: RunBody = if body.is_empty() {
        RunBody::default()
    } else {
        parse(&body)?
    };
    let f = ui.flow(&id).await?;
    let mut vars = ui.var_defaults().remove(&f.id).unwrap_or_default();
    vars.extend(b.vars);
    // Lines written before this run belong to earlier runs.
    ui.ingest_audit();
    let run_id = lock(&ui.runs).start_flow(&f.name, &f.id, now_ms());
    ui.send_status_changes();
    let (ui2, rid) = (ui.clone(), run_id.clone());
    tokio::spawn(async move {
        let cmd = Command::FlowRun {
            name: f.name.clone(),
            vars,
            allow: Vec::new(),
        };
        let res = ui2.call_as(rid.clone(), cmd).await;
        let (status, error) = match res {
            Ok(v) => match v["outcome"].as_str() {
                Some("done") => (RunStatus::Done, None),
                Some("denied") => (RunStatus::Stopped, Some("denied by the user".to_string())),
                Some("unanswered") => (
                    RunStatus::Stopped,
                    Some("nobody answered the approval (timed out)".to_string()),
                ),
                _ => (
                    RunStatus::Failed,
                    Some(
                        v["reason"]
                            .as_str()
                            .or(v["error"].as_str())
                            .unwrap_or("replay failed")
                            .to_string(),
                    ),
                ),
            },
            Err(e) => (RunStatus::Failed, Some(e.1)),
        };
        // Take in the run's last lines before closing it, or they would start a new run.
        ui2.ingest_audit();
        lock(&ui2.runs).finish(&rid, status, error, now_ms());
        ui2.send_status_changes();
    });
    Ok(Json(json!({"run_id": run_id})))
}

#[derive(Deserialize)]
struct AuditParams {
    q: Option<String>,
    kind: Option<String>,
    outcome: Option<String>,
    run_id: Option<String>,
    since: Option<String>,
    limit: Option<usize>,
}

async fn audit(State(ui): State<Arc<Ui>>, Query(p): Query<AuditParams>) -> ApiResult {
    let since = match p.since.as_deref().filter(|s| !s.is_empty()) {
        Some(s) => Some(
            s.parse()
                .map_err(|_| ApiError::bad("since must be unix seconds"))?,
        ),
        None => None,
    };
    let (entries, total) = lock(&ui.runs).audit(&AuditQuery {
        q: p.q,
        kind: p.kind,
        outcome: p.outcome,
        run_id: p.run_id,
        since,
        limit: p.limit,
    });
    Ok(Json(json!({"entries": entries, "total": total})))
}

#[derive(Deserialize)]
struct Days {
    days: Option<u32>,
}

/// UTC `YYYY-MM-DD` of a unix time (Howard Hinnant's civil-from-days).
pub(crate) fn ymd(secs: i64) -> String {
    let z = secs.div_euclid(86_400) + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}")
}

fn usage_row(key: String, label: String) -> Value {
    json!({
        "key": key, "label": label, "runs": 0, "llm_calls": 0, "input_tokens": 0,
        "output_tokens": 0, "cost_usd": 0.0, "replay_steps": 0, "llm_steps": 0,
    })
}

fn add_run(row: &mut Value, r: &bagent_flow::RunRecord, steps: usize) {
    let healed = r.healed_steps as usize;
    let add = |row: &mut Value, k: &str, n: f64| {
        row[k] = json!(row[k].as_f64().unwrap_or(0.0) + n);
    };
    add(row, "runs", 1.0);
    add(row, "llm_calls", f64::from(r.llm_calls));
    // The runs table keeps one token count; it is mostly prompt.
    add(row, "input_tokens", r.tokens as f64);
    add(row, "cost_usd", r.cost_usd);
    add(row, "replay_steps", steps.saturating_sub(healed) as f64);
    add(row, "llm_steps", healed as f64);
    for k in [
        "runs",
        "llm_calls",
        "input_tokens",
        "output_tokens",
        "replay_steps",
        "llm_steps",
    ] {
        row[k] = json!(row[k].as_f64().unwrap_or(0.0) as u64);
    }
}

/// One `druzhe run` from agent-runs.jsonl as a usage row: every model call it made.
fn agent_row(v: &Value) -> Value {
    let n = |k: &str| v[k].as_u64().unwrap_or(0);
    let flow = v["flow"].as_str().unwrap_or("task");
    let mut row = usage_row(
        format!("agent-run-{}", v["run_id"].as_str().unwrap_or_default()),
        format!("run: {flow}"),
    );
    row["runs"] = json!(1);
    row["llm_calls"] = json!(n("llm_calls"));
    row["input_tokens"] =
        json!(n("input_tokens") + n("cache_read_tokens") + n("cache_write_tokens"));
    row["output_tokens"] = json!(n("output_tokens"));
    row["cost_usd"] = json!(v["cost_usd"].as_f64().unwrap_or(0.0));
    row["replay_steps"] = json!(n("replay_steps"));
    row["llm_steps"] = json!(n("model_steps"));
    row
}

fn add_row(day: &mut Value, row: &Value) {
    for k in [
        "runs",
        "llm_calls",
        "input_tokens",
        "output_tokens",
        "replay_steps",
        "llm_steps",
    ] {
        day[k] = json!(day[k].as_u64().unwrap_or(0) + row[k].as_u64().unwrap_or(0));
    }
    day["cost_usd"] =
        json!(day["cost_usd"].as_f64().unwrap_or(0.0) + row["cost_usd"].as_f64().unwrap_or(0.0));
}

/// Per run and per day: `druzhe run` tasks from agent-runs.jsonl, and the other flow replays
/// from the flow store's runs table (a task's own replay row is counted once, with the task).
async fn usage(State(ui): State<Arc<Ui>>, Query(q): Query<Days>) -> ApiResult {
    let days = q.days.unwrap_or(30).clamp(1, 366);
    let today = (now_ms() / 1000) as i64 / 86_400;
    let first = today - i64::from(days) + 1;
    let mut by_day: BTreeMap<String, Value> = (first..=today)
        .map(|d| {
            let k = ymd(d * 86_400);
            (k.clone(), usage_row(k.clone(), k))
        })
        .collect();
    let mut by_task = Vec::new();
    let agent_runs: Vec<Value> = std::fs::read_to_string(ui.svc.paths.agent_runs())
        .unwrap_or_default()
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect();
    let counted: HashSet<i64> = agent_runs
        .iter()
        .filter_map(|v| v["flow_run_id"].as_i64())
        .collect();
    for v in &agent_runs {
        let started = v["started_at"].as_i64().unwrap_or(0);
        if started.div_euclid(86_400) < first {
            continue;
        }
        let mut row = agent_row(v);
        if let Some(day) = by_day.get_mut(&ymd(started)) {
            add_row(day, &row);
        }
        row["started_at"] = json!(started);
        by_task.push(row);
    }
    for f in ui.store.list().await.map_err(anyhow::Error::from)? {
        for r in ui.store.runs(&f.id).await.map_err(anyhow::Error::from)? {
            if r.started_at.div_euclid(86_400) < first || r.id.is_some_and(|i| counted.contains(&i))
            {
                continue;
            }
            let id = r.id.unwrap_or_default();
            let mut row = usage_row(format!("flow-run-{id}"), format!("flow: {}", f.name));
            add_run(&mut row, &r, f.steps.len());
            row["started_at"] = json!(r.started_at);
            by_task.push(row);
            if let Some(day) = by_day.get_mut(&ymd(r.started_at)) {
                add_run(day, &r, f.steps.len());
            }
        }
    }
    by_task.sort_by_key(|r| std::cmp::Reverse(r["started_at"].as_i64()));
    for r in &mut by_task {
        r.as_object_mut().map(|o| o.remove("started_at"));
    }
    Ok(Json(json!({
        "days": days,
        "by_task": by_task,
        "by_day": by_day.into_values().collect::<Vec<_>>(),
    })))
}

#[derive(Deserialize)]
struct PeriodQuery {
    period: Option<String>,
}

async fn overview(State(ui): State<Arc<Ui>>, Query(q): Query<PeriodQuery>) -> ApiResult {
    let period = crate::overview::Period::parse(q.period.as_deref())
        .map_err(|e| ApiError::bad(e.to_string()))?;
    let logs = ui.config()?.usage.read_agent_logs;
    let env = lock(&ui.agent_env).clone();
    let v = crate::overview::overview(&ui.svc.paths, &ui.store, logs, env, period).await?;
    Ok(Json(v))
}

async fn settings_get(State(ui): State<Arc<Ui>>) -> ApiResult {
    Ok(Json(settings::view(&ui.config()?, &ui.svc.profile_keys())))
}

/// Saved to config.toml and applied at once: every field here (providers, tiers,
/// allowlist) is read per run or action.
async fn settings_put(State(ui): State<Arc<Ui>>, body: Bytes) -> ApiResult {
    let s: settings::Settings = parse(&body)?;
    let _w = ui.svc.config_write();
    let mut c = ui.config()?;
    settings::apply(&mut c, s, &ui.svc.paths.own_dirs())
        .map_err(|e| ApiError::bad(format!("{e:#}")))?;
    settings::save(&ui.svc.paths.config_file(), &c)?;
    ui.svc.reload_config(c.clone());
    Ok(Json(settings::view(&c, &ui.svc.profile_keys())))
}

/// Settings › Updates: versions, the last check, an update in progress.
async fn updates_get(State(ui): State<Arc<Ui>>) -> ApiResult {
    Ok(Json(ui.svc.update_status()))
}

/// "Check now": asks GitHub now, unless the user turned checks off.
async fn updates_check(State(ui): State<Arc<Ui>>) -> ApiResult {
    ui.svc
        .check_updates(true)
        .await
        .map(Json)
        .map_err(|e| ApiError::bad(format!("{e:#}")))
}

/// "Update": installs in the background; progress comes as `update` events, and on success
/// this process restarts on the new binary.
async fn updates_install(State(ui): State<Arc<Ui>>) -> ApiResult {
    let svc = ui.svc.clone();
    tokio::spawn(async move {
        if let Err(e) = svc.run_update().await {
            tracing::warn!("update: {e:#}");
            svc.update_failed(format!("{e:#}"));
        }
    });
    Ok(Json(ui.svc.update_status()))
}

/// The profile's key names; values come one at a time, when the user presses Show.
async fn profile_keys(State(ui): State<Arc<Ui>>) -> ApiResult {
    Ok(Json(json!({"keys": ui.svc.profile_keys()})))
}

async fn profile_show(State(ui): State<Arc<Ui>>, Path(key): Path<String>) -> ApiResult {
    let value = ui
        .svc
        .profile_value(&key)
        .map_err(|e| ApiError::bad(format!("{e:#}")))?;
    Ok(Json(json!({"key": key, "value": value})))
}

#[derive(Deserialize)]
struct ProfileBody {
    value: String,
}

async fn profile_put(State(ui): State<Arc<Ui>>, Path(key): Path<String>, body: Bytes) -> ApiResult {
    let b: ProfileBody = parse(&body)?;
    ui.svc
        .set_profile(&key, &b.value)
        .map_err(|e| ApiError::bad(format!("{e:#}")))?;
    profile_keys(State(ui)).await
}

async fn profile_delete(State(ui): State<Arc<Ui>>, Path(key): Path<String>) -> ApiResult {
    ui.svc
        .delete_profile(&key)
        .map_err(|e| ApiError::bad(format!("{e:#}")))?;
    profile_keys(State(ui)).await
}

async fn connection_get(State(ui): State<Arc<Ui>>) -> ApiResult {
    Ok(Json(ui.connection().await))
}

#[derive(Deserialize)]
struct ModeBody {
    mode: String,
}

async fn connection_put(State(ui): State<Arc<Ui>>, body: Bytes) -> ApiResult {
    let b: ModeBody = parse(&body)?;
    {
        let _w = ui.svc.config_write();
        let mut c = ui.config()?;
        settings::set_connection_mode(&mut c, &b.mode).map_err(|e| ApiError::bad(e.to_string()))?;
        settings::save(&ui.svc.paths.config_file(), &c)?;
    }
    Ok(Json(ui.connection().await))
}

async fn attach(State(ui): State<Arc<Ui>>, Path(id): Path<String>) -> ApiResult {
    ui.call(Command::Attach {
        ws_url: None,
        port: None,
        user_data_dir: None,
        extension: false,
        tab: Some(id),
    })
    .await?;
    let c = ui.connection().await;
    ui.emit("connection", c.clone());
    Ok(Json(c))
}

/// Settings › Tabs: the user takes a tab back from Druzhe (the extension detaches it and drops
/// its grant, closing it if the agent opened it).
async fn release(State(ui): State<Arc<Ui>>, Path(id): Path<i64>) -> ApiResult {
    ui.svc
        .relay()
        .release(id)
        .map_err(|e| ApiError::bad(format!("{e:#}")))?;
    let c = ui.connection().await;
    ui.emit("connection", c.clone());
    Ok(Json(c))
}

/// The human check the user is asked to solve now, or null.
/// Every open handover and notice, oldest first.
async fn attention(State(ui): State<Arc<Ui>>) -> Json<Vec<crate::handover::Item>> {
    Json(ui.svc.attention().open())
}

/// The fix button of a notice on the dashboard ("Allow this site", "Done, continue").
async fn attention_fix(State(ui): State<Arc<Ui>>, Path(id): Path<u64>) -> ApiResult {
    ui.svc
        .fix_attention(id)
        .map_err(|e| ApiError::bad(format!("{e:#}")))?;
    Ok(Json(json!({"fixed": id})))
}

/// "Not now" on a notice from the dashboard: the waiting action fails as declined.
async fn attention_decline(State(ui): State<Arc<Ui>>, Path(id): Path<u64>) -> ApiResult {
    ui.svc
        .decline_attention(id)
        .map_err(|e| ApiError::bad(format!("{e:#}")))?;
    Ok(Json(json!({"declined": id})))
}

async fn events(State(ui): State<Arc<Ui>>) -> impl IntoResponse {
    let rx = ui.events.subscribe();
    let stream = futures_util::stream::unfold(rx, |mut rx| async move {
        loop {
            match rx.recv().await {
                Ok(ev) => {
                    let e = SseEvent::default().event(ev.name).data(ev.data.to_string());
                    return Some((Ok::<_, Infallible>(e), rx));
                }
                // A slow client misses some events; the UI refetches on the next one.
                Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(broadcast::error::RecvError::Closed) => return None,
            }
        }
    });
    Sse::new(stream).keep_alive(
        KeepAlive::new()
            .interval(Duration::from_secs(15))
            .text("ping"),
    )
}

fn gen_token() -> Result<String> {
    let mut buf = [0u8; 16];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut buf))
        .context("generate dashboard token")?;
    Ok(buf.iter().map(|b| format!("{b:02x}")).collect())
}

fn open_browser(url: &str) {
    let opener = if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    if let Err(e) = std::process::Command::new(opener)
        .arg(url)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
    {
        eprintln!("could not open a browser ({e}); open the URL above");
    }
}

/// Where the dashboard token is kept (0600) while a dashboard runs.
pub fn token_file(paths: &Paths) -> PathBuf {
    paths.runtime_dir.join("ui.token")
}

fn write_private(path: &std::path::Path, text: &str) -> Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let _ = std::fs::remove_file(path);
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
        .with_context(|| format!("write {}", path.display()))?;
    f.write_all(text.as_bytes())?;
    Ok(())
}

/// A dashboard being served by this process.
pub struct Dashboard {
    pub url: String,
    pub server: tokio::task::JoinHandle<Result<()>>,
}

/// Serves the dashboard for `svc` on 127.0.0.1:`port` (0: any free one) with `token`, a new
/// one if None. Announces the port and token in the runtime dir, keeps the agent off the
/// port, and takes confirmations from the hub.
pub async fn serve_dashboard(
    svc: Arc<Service>,
    port: u16,
    token: Option<String>,
) -> Result<Dashboard> {
    let tcp = tokio::net::TcpListener::bind(("127.0.0.1", port))
        .await
        .with_context(|| format!("bind 127.0.0.1:{port}"))?;
    let port = tcp.local_addr()?.port();
    // The dashboard opens in the Chrome being driven: keep the agent off it, in this
    // process and in any other that reads the announced port.
    svc.set_ui_port(port);
    let paths = &svc.paths;
    std::fs::create_dir_all(&paths.runtime_dir)?;
    std::fs::write(paths.ui_port_file(), format!("{port}\n"))?;
    let token = match token {
        Some(t) => t,
        None => gen_token()?,
    };
    write_private(&token_file(paths), &token)?;
    let ui = Ui::new(svc.clone(), svc.store(), token, port);
    ui.spawn_workers(svc.confirm_hub().map(|h| h.subscribe()));
    let url = format!("http://127.0.0.1:{port}/#token={}", ui.token);
    svc.set_dashboard_url(url.clone());
    tracing::info!(port, "dashboard started");
    let app = ui.router();
    let server =
        tokio::spawn(async move { axum::serve(tcp, app).await.context("dashboard server") });
    Ok(Dashboard { url, server })
}

/// Set (to "1") by the restart after an update when the old process served a dashboard: the
/// new one serves it again from the port and token it announced. Never carries the token.
pub const RESUME_ENV: &str = "DRUZHE_RESUME_DASHBOARD";

/// The port and token a dashboard announced in the runtime dir.
pub fn announced(paths: &Paths) -> Option<(u16, Option<String>)> {
    let port = std::fs::read_to_string(paths.ui_port_file())
        .ok()
        .and_then(|s| s.trim().parse::<u16>().ok())?;
    let token = std::fs::read_to_string(token_file(paths))
        .ok()
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty());
    Some((port, token))
}

/// The dashboard to serve again after an update's restart (see `RESUME_ENV`).
pub fn resumed(paths: &Paths) -> Option<(u16, Option<String>)> {
    std::env::var_os(RESUME_ENV)
        .is_some_and(|v| v == "1")
        .then(|| announced(paths))
        .flatten()
}

/// A plain daemon restarted by an update: serves the dashboard it served before.
pub async fn resume_for(svc: Arc<Service>) {
    let Some((port, token)) = resumed(&svc.paths) else {
        return;
    };
    match serve_dashboard(svc, port, token).await {
        Ok(d) => {
            tokio::spawn(async move {
                if let Ok(Err(e)) = d.server.await {
                    tracing::warn!("dashboard: {e:#}");
                }
            });
        }
        Err(e) => tracing::warn!("dashboard not served again: {e:#}"),
    }
}

/// Removes what `serve_dashboard` announced.
pub fn forget_dashboard(paths: &Paths) {
    let _ = std::fs::remove_file(paths.ui_port_file());
    let _ = std::fs::remove_file(token_file(paths));
}

/// `ui_start` on the socket: the dashboard URL of this process, serving it first under
/// `druzhe mcp`. Any other process refuses, even one serving a dashboard the extension's gear
/// opened: that URL (with its token) goes only to the extension.
pub async fn start_for(svc: Arc<Service>, port: u16) -> Result<Value> {
    if svc.mode() != "mcp" {
        anyhow::bail!(
            "the running Druzhe daemon serves no dashboard; stop it (`druzhe stop`) and run \
             `druzhe ui` again"
        );
    }
    Ok(json!({"url": serve_once(svc, port).await?}))
}

/// The extension's gear (`dashboard_open` over the relay): the dashboard URL of this process,
/// serving one on a free loopback port first, whatever runs it. The URL goes only to the
/// extension.
pub async fn open_for(svc: Arc<Service>) -> Result<String> {
    serve_once(svc, 0).await
}

/// The dashboard this process serves, started on `port` if there is none; served until the
/// process exits.
async fn serve_once(svc: Arc<Service>, port: u16) -> Result<String> {
    if let Some(url) = svc.dashboard_url() {
        return Ok(url);
    }
    let d = serve_dashboard(svc, port, None).await?;
    tokio::spawn(async move {
        if let Ok(Err(e)) = d.server.await {
            tracing::warn!("dashboard: {e:#}");
        }
    });
    Ok(d.url)
}

/// `druzhe ui` while `druzhe mcp` holds the socket: that process serves the dashboard.
async fn ask_owner(socket: &std::path::Path, port: u16) -> Option<Result<String>> {
    let mut c = Client::connect(socket).await.ok()?;
    let status = c.call(Command::Status).await.ok()?.data.unwrap_or_default();
    if status["mode"].as_str() != Some("mcp") {
        return None;
    }
    let r = match c.call(Command::UiStart { port }).await {
        Ok(r) => r,
        Err(e) => return Some(Err(e)),
    };
    Some(match (r.success, r.data) {
        (true, Some(d)) => d["url"]
            .as_str()
            .map(String::from)
            .context("ui_start returned no url"),
        _ => Err(anyhow::anyhow!(
            "{}",
            r.error.unwrap_or_else(|| "ui_start failed".into())
        )),
    })
}

/// `druzhe ui`: the daemon in the foreground plus the dashboard, until Ctrl-C or `druzhe stop`.
/// While `druzhe mcp` runs, it serves the dashboard instead and this returns once it is open.
pub async fn run(paths: Paths, config: Config, port: u16, open: bool) -> Result<()> {
    if let Some(url) = ask_owner(&paths.socket(), port).await {
        let url = url?;
        println!("{url}");
        if open {
            open_browser(&url);
        }
        return Ok(());
    }
    std::fs::create_dir_all(&paths.data_dir)?;
    daemon::init_logging(&paths.log_file())?;
    let socket = daemon::bind(&paths.socket())
        .await
        .context("`druzhe ui` runs the daemon itself; stop the running one with `druzhe stop`")?;
    let pid_file = paths.pid_file();
    std::fs::write(&pid_file, format!("{}\n", std::process::id()))?;
    let result = async {
        let svc = Arc::new(Service::open(paths.clone(), config).await?);
        // `druzhe mcp` takes over from this process, keeping the dashboard's port and token.
        svc.set_mode("ui");
        // After an update's restart: the same port and token, and the tab that is already open.
        let (port, token, open) = match resumed(&paths) {
            Some((p, t)) => (p, t, false),
            None => (port, None, open),
        };
        let mut d = serve_dashboard(svc.clone(), port, token).await?;
        println!("{}", d.url);
        if open {
            open_browser(&d.url);
        }
        // The user ends this process; never exit for idleness while the dashboard is up.
        let forever = Duration::from_secs(u64::MAX / 4);
        let r = tokio::select! {
            r = &mut d.server => r.context("dashboard task")?,
            r = daemon::serve(socket, svc, forever) => r,
            _ = tokio::signal::ctrl_c() => Ok(()),
        };
        d.server.abort();
        r
    }
    .await;
    let _ = std::fs::remove_file(paths.socket());
    let _ = std::fs::remove_file(&pid_file);
    forget_dashboard(&paths);
    tracing::info!("daemon stopped");
    result
}
