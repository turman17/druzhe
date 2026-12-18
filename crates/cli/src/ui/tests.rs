//! Dashboard API tests through the router: guard, endpoint shapes against webui/mock, the
//! confirmation round trip and the event stream.

use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::http::{Request as HttpRequest, StatusCode, header};
use bagent_core::{Action, Flow, Locator, Step};
use bagent_flow::FlowStore;
use bagent_guard::{AuditEntry, AuditLog, Vault};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tower::ServiceExt;

use super::*;
use crate::record::fake::{self as cast, FakeCdp, jpeg, until};
use crate::service::Parts;
use crate::testkit::{FakeBrowser, temp_dir};

const PORT: u16 = 4741;
const TOKEN: &str = "t0k3n";

struct Env {
    ui: Arc<Ui>,
    app: Router,
    fake: Arc<FakeBrowser>,
    paths: Paths,
    /// The tab the screencast runs on.
    cdp: Arc<FakeCdp>,
}

async fn env(name: &str) -> Env {
    let dir = temp_dir(name);
    let paths = Paths {
        config_dir: dir.join("c"),
        data_dir: dir.join("d"),
        runtime_dir: dir.join("r"),
    };
    std::fs::create_dir_all(&paths.data_dir).unwrap();
    let store = FlowStore::in_memory().await.unwrap();
    let hub = crate::confirm::ConfirmHub::new(Duration::from_secs(30), vec![]);
    let svc = Service::from_parts(Parts {
        paths: paths.clone(),
        config: Config::default(),
        store: store.clone(),
        audit: AuditLog::open(&paths.audit_log()).unwrap(),
        vault: Vault::from_toml("").unwrap(),
        confirm: hub.clone(),
    });
    let fake = Arc::new(FakeBrowser::new("https://shop.test/form"));
    svc.set_browser(fake.clone()).await;
    let (cdp, _, live) = cast::live(&dir.join("rec"));
    let ui = Ui::with_live(Arc::new(svc), store, TOKEN.into(), PORT, live);
    ui.spawn_workers(Some(hub.subscribe()));
    let app = ui.router();
    Env {
        ui,
        app,
        fake,
        paths,
        cdp,
    }
}

fn req(method: &str, path: &str) -> axum::http::request::Builder {
    HttpRequest::builder()
        .method(method)
        .uri(path)
        .header(header::HOST, format!("127.0.0.1:{PORT}"))
        .header(header::AUTHORIZATION, format!("Bearer {TOKEN}"))
        .header(header::ORIGIN, format!("http://127.0.0.1:{PORT}"))
}

async fn send_raw(
    app: &Router,
    r: HttpRequest<Body>,
) -> (StatusCode, axum::http::HeaderMap, Vec<u8>) {
    let resp = app.clone().oneshot(r).await.unwrap();
    let (parts, body) = resp.into_parts();
    let bytes = body.collect().await.unwrap().to_bytes().to_vec();
    (parts.status, parts.headers, bytes)
}

async fn call(app: &Router, method: &str, path: &str, body: Option<Value>) -> (StatusCode, Value) {
    let b = match &body {
        Some(v) => Body::from(v.to_string()),
        None => Body::empty(),
    };
    let r = req(method, path)
        .header(header::CONTENT_TYPE, "application/json")
        .body(b)
        .unwrap();
    let (status, _, bytes) = send_raw(app, r).await;
    let v = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, v)
}

async fn get_ok(app: &Router, path: &str) -> Value {
    let (s, v) = call(app, "GET", path, None).await;
    assert_eq!(s, StatusCode::OK, "{path}: {v}");
    v
}

fn flow(name: &str, submit: bool) -> Flow {
    let step = |action| Step {
        action,
        locators: vec![],
        postcondition: None,
        irreversible: false,
        note: None,
    };
    let mut steps = vec![step(Action::Fill {
        target: Locator::role("button", "Next").into(),
        value: "%q%".into(),
    })];
    if submit {
        steps.push(step(Action::Click {
            target: Locator::role("button", "Submit").into(),
        }));
    }
    Flow {
        id: format!("id-{name}"),
        name: name.into(),
        version: 1,
        url_patterns: vec!["https://shop.test/*".into()],
        vars: vec!["q".into()],
        steps,
        created_at: 1,
        updated_at: 1,
    }
}

fn mock(name: &str) -> Value {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../webui/mock/");
    serde_json::from_str(&std::fs::read_to_string(format!("{path}{name}.json")).unwrap()).unwrap()
}

/// Same object keys as the mock, recursively (first element of arrays). Optional keys and
/// opaque values (core `action`/`flow`, the `var_defaults` map) are skipped; nulls match anything.
/// `learned` (a confirmation's learned-approval line), `sending` (what a held click would
/// send, absent when asked before acting) and a flow's `schedule` may be missing on either side.
fn same_shape(actual: &Value, mock: &Value, at: &str) {
    const OPTIONAL: [&str; 5] = [
        "error",
        "restart_required",
        "learned",
        "sending",
        "schedule",
    ];
    const OPAQUE: [&str; 3] = ["action", "flow", "var_defaults"];
    match (actual, mock) {
        (Value::Object(a), Value::Object(m)) => {
            let keys = |o: &serde_json::Map<String, Value>| {
                let mut k: Vec<String> = o
                    .keys()
                    .filter(|k| !OPTIONAL.contains(&k.as_str()))
                    .cloned()
                    .collect();
                k.sort();
                k
            };
            assert_eq!(keys(a), keys(m), "keys differ at {at}");
            for (k, mv) in m {
                if let Some(av) = a.get(k)
                    && !OPAQUE.contains(&k.as_str())
                {
                    same_shape(av, mv, &format!("{at}.{k}"));
                }
            }
        }
        (Value::Array(a), Value::Array(m)) => {
            if let (Some(a0), Some(m0)) = (a.first(), m.first()) {
                same_shape(a0, m0, &format!("{at}[0]"));
            }
        }
        (Value::Null, _) | (_, Value::Null) => {}
        (a, m) => assert_eq!(
            std::mem::discriminant(a),
            std::mem::discriminant(m),
            "type differs at {at}: {a} vs {m}"
        ),
    }
}

async fn wait_for<F: Fn(&Value) -> bool>(app: &Router, path: &str, ok: F) -> Value {
    for _ in 0..200 {
        let v = get_ok(app, path).await;
        if ok(&v) {
            return v;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("timed out waiting on {path}");
}

#[tokio::test]
async fn api_needs_token_host_and_origin_on_writes() {
    let e = env("ui-guard").await;
    let base = |m: &str, p: &str| {
        HttpRequest::builder()
            .method(m)
            .uri(p)
            .header(header::HOST, format!("127.0.0.1:{PORT}"))
    };
    let no_token = base("GET", "/api/status").body(Body::empty()).unwrap();
    assert_eq!(send_raw(&e.app, no_token).await.0, StatusCode::UNAUTHORIZED);
    let wrong = base("GET", "/api/status")
        .header(header::AUTHORIZATION, "Bearer nope!")
        .body(Body::empty())
        .unwrap();
    assert_eq!(send_raw(&e.app, wrong).await.0, StatusCode::UNAUTHORIZED);
    // Token in the query string is not accepted.
    let query = base("GET", &format!("/api/status?token={TOKEN}"))
        .body(Body::empty())
        .unwrap();
    assert_eq!(send_raw(&e.app, query).await.0, StatusCode::UNAUTHORIZED);

    for host in [
        "evil.test",
        "127.0.0.1:1",
        "localhost",
        "127.0.0.1.evil.test:4741",
    ] {
        let r = req("GET", "/api/status")
            .header(header::HOST, host)
            .body(Body::empty())
            .unwrap();
        let mut r = r;
        r.headers_mut().insert(header::HOST, host.parse().unwrap());
        assert_eq!(send_raw(&e.app, r).await.0, StatusCode::FORBIDDEN, "{host}");
    }
    let mut local = req("GET", "/api/status").body(Body::empty()).unwrap();
    local
        .headers_mut()
        .insert(header::HOST, format!("localhost:{PORT}").parse().unwrap());
    assert_eq!(send_raw(&e.app, local).await.0, StatusCode::OK);

    for origin in [None, Some("http://evil.test"), Some("http://127.0.0.1:1")] {
        let mut r = req("POST", "/api/confirmations/c-1")
            .body(Body::from(r#"{"decision":"approve"}"#))
            .unwrap();
        r.headers_mut().remove(header::ORIGIN);
        if let Some(o) = origin {
            r.headers_mut().insert(header::ORIGIN, o.parse().unwrap());
        }
        let (s, _, body) = send_raw(&e.app, r).await;
        assert_eq!(s, StatusCode::FORBIDDEN, "{origin:?}");
        let v: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(v["error"], "bad origin");
    }
    // GET needs no Origin.
    let mut r = req("GET", "/api/runs").body(Body::empty()).unwrap();
    r.headers_mut().remove(header::ORIGIN);
    assert_eq!(send_raw(&e.app, r).await.0, StatusCode::OK);
    let (s, v) = call(&e.app, "GET", "/api/nope", None).await;
    assert_eq!((s, v["error"].is_string()), (StatusCode::NOT_FOUND, true));
}

#[tokio::test]
async fn serves_the_embedded_app_with_csp() {
    let e = env("ui-static").await;
    let r = HttpRequest::builder()
        .uri("/")
        .header(header::HOST, format!("127.0.0.1:{PORT}"))
        .body(Body::empty())
        .unwrap();
    let (s, h, body) = send_raw(&e.app, r).await;
    assert_eq!(s, StatusCode::OK);
    let html = String::from_utf8(body).unwrap();
    assert!(html.contains("<div id=\"root\">"));
    let csp = h[header::CONTENT_SECURITY_POLICY].to_str().unwrap();
    assert!(
        html.contains(&format!("content=\"{csp}\"")),
        "CSP header must match the meta tag"
    );
    assert_eq!(h[header::X_FRAME_OPTIONS], "DENY");
    let r = HttpRequest::builder()
        .uri("/app.js")
        .header(header::HOST, "evil.test")
        .body(Body::empty())
        .unwrap();
    assert_eq!(send_raw(&e.app, r).await.0, StatusCode::FORBIDDEN);
    let r = HttpRequest::builder()
        .uri("/app.js")
        .header(header::HOST, format!("localhost:{PORT}"))
        .body(Body::empty())
        .unwrap();
    let (s, h, _) = send_raw(&e.app, r).await;
    assert_eq!(s, StatusCode::OK);
    assert!(
        h[header::CONTENT_TYPE]
            .to_str()
            .unwrap()
            .starts_with("application/javascript")
    );
}

/// Imports a flow with a submit step, runs it from the API, approves the confirmation, and
/// checks the run, the audit and the event stream along the way.
#[tokio::test]
async fn approving_in_the_ui_unblocks_the_submit() {
    let e = env("ui-approve").await;
    let events = send_raw_stream(&e.app).await;

    let (s, v) = call(
        &e.app,
        "POST",
        "/api/flows/import",
        Some(json!(flow("apply", true))),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    same_shape(&v, &summary_mock(), "FlowSummary");
    let (s, _) = call(
        &e.app,
        "POST",
        "/api/flows/import",
        Some(json!(flow("apply", true))),
    )
    .await;
    assert_eq!(s, StatusCode::CONFLICT);

    let (s, _) = call(
        &e.app,
        "PUT",
        "/api/flows/id-apply/vars",
        Some(json!({"defaults": {"zz": "1"}})),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let (s, d) = call(
        &e.app,
        "PUT",
        "/api/flows/id-apply/vars",
        Some(json!({"defaults": {"q": "hi"}})),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(d["var_defaults"]["q"], "hi");

    let (s, v) = call(
        &e.app,
        "POST",
        "/api/flows/id-apply/run",
        Some(json!({"vars": {}})),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let run_id = v["run_id"].as_str().unwrap().to_string();

    let pending = wait_for(&e.app, "/api/confirmations", |v| {
        v.as_array().is_some_and(|a| !a.is_empty())
    })
    .await;
    same_shape(&pending, &mock("confirmations"), "Confirmation[]");
    let c = &pending[0];
    assert_eq!(c["run_id"], run_id.as_str());
    assert_eq!(
        e.fake.acts.lock().unwrap().len(),
        1,
        "submit ran before approval"
    );
    let run = get_ok(&e.app, &format!("/api/runs/{run_id}")).await;
    assert_eq!(run["status"], "waiting_confirm");
    let status = get_ok(&e.app, "/api/status").await;
    assert_eq!(status["pending_confirmations"], 1);
    assert_eq!(status["run"]["id"], run_id.as_str());

    let path = format!("/api/confirmations/{}", c["id"].as_str().unwrap());
    let (s, v) = call(&e.app, "POST", &path, Some(json!({"decision": "maybe"}))).await;
    assert_eq!((s, v["error"].is_string()), (StatusCode::BAD_REQUEST, true));
    let (s, v) = call(&e.app, "POST", &path, Some(json!({"decision": "approve"}))).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(v, json!({"id": c["id"], "decision": "approve"}));
    let (s, _) = call(&e.app, "POST", &path, Some(json!({"decision": "approve"}))).await;
    assert_eq!(s, StatusCode::NOT_FOUND, "answered twice");

    let run = wait_for(&e.app, &format!("/api/runs/{run_id}"), |v| {
        v["status"] == "done"
    })
    .await;
    assert_eq!(e.fake.acts.lock().unwrap().len(), 2);
    assert!(matches!(&e.fake.acts.lock().unwrap()[0], Action::Fill { value, .. } if value == "hi"));
    same_shape(&run, &mock("run"), "Run");
    assert_eq!(run["steps"].as_array().unwrap().len(), 2);
    assert_eq!(run["steps"][1]["status"], "ok");
    let list = get_ok(&e.app, "/api/runs?limit=5").await;
    same_shape(&list, &mock("runs"), "RunSummary[]");
    assert_eq!(list[0]["id"], run_id.as_str());
    assert_eq!(
        get_ok(&e.app, "/api/runs/current").await,
        json!({"run": null})
    );

    let audit = get_ok(
        &e.app,
        &format!("/api/audit?run_id={run_id}&outcome=approved"),
    )
    .await;
    assert_eq!(audit["total"], 1);
    same_shape(&audit["entries"], &mock("audit"), "AuditEntry[]");

    let names = events
        .collect_until(&[
            "confirmation",
            "confirmation_resolved",
            "run_step",
            "run_status",
        ])
        .await;
    assert!(names.contains(&"run_status".to_string()));
}

/// Reads `/api/events` in the background and records event names.
struct EventLog(Arc<std::sync::Mutex<String>>);

impl EventLog {
    async fn collect_until(&self, want: &[&str]) -> Vec<String> {
        for _ in 0..200 {
            let text = self.0.lock().unwrap().clone();
            let names: Vec<String> = text
                .lines()
                .filter_map(|l| l.strip_prefix("event: "))
                .map(String::from)
                .collect();
            if want.iter().all(|w| names.iter().any(|n| n == w)) {
                // Every frame is `event:` plus one JSON `data:` line.
                for l in text.lines().filter_map(|l| l.strip_prefix("data: ")) {
                    serde_json::from_str::<Value>(l).expect("data is one JSON line");
                }
                return names;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        panic!("events missing; got:\n{}", self.0.lock().unwrap());
    }
}

async fn send_raw_stream(app: &Router) -> EventLog {
    let r = req("GET", "/api/events").body(Body::empty()).unwrap();
    let resp = app.clone().oneshot(r).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert!(
        resp.headers()[header::CONTENT_TYPE]
            .to_str()
            .unwrap()
            .starts_with("text/event-stream")
    );
    let log = Arc::new(std::sync::Mutex::new(String::new()));
    let sink = log.clone();
    let mut body = resp.into_body();
    tokio::spawn(async move {
        while let Some(Ok(frame)) = body.frame().await {
            if let Some(d) = frame.data_ref() {
                sink.lock().unwrap().push_str(&String::from_utf8_lossy(d));
            }
        }
    });
    EventLog(log)
}

#[tokio::test]
async fn attention_is_served_and_streamed_until_resolved() {
    let e = env("ui-attention").await;
    assert_eq!(get_ok(&e.app, "/api/attention").await, json!([]));
    let events = send_raw_stream(&e.app).await;
    let svc = e.ui.svc.clone();
    svc.attention().set_poll(Duration::from_millis(10));
    e.fake
        .captcha
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let waiting = tokio::spawn(async move {
        svc.handover(None, Duration::from_secs(30), "act:mcp-1")
            .await
            .unwrap()
    });
    let item = wait_for(&e.app, "/api/attention", |v| v != &json!([])).await;
    assert_eq!(
        item,
        json!([{"id": 1, "kind": "captcha", "site": "shop.test",
               "message": "Solve the check on shop.test. Druzhe continues by itself.",
               "tab_id": null}])
    );
    events.collect_until(&["attention"]).await;
    e.fake
        .captcha
        .store(false, std::sync::atomic::Ordering::SeqCst);
    assert!(waiting.await.unwrap());
    events.collect_until(&["attention_resolved"]).await;
    assert_eq!(get_ok(&e.app, "/api/attention").await, json!([]));
}

#[tokio::test]
async fn schedules_recaps_steps_and_stop() {
    let e = env("ui-schedule").await;
    let events = send_raw_stream(&e.app).await;
    call(
        &e.app,
        "POST",
        "/api/flows/import",
        Some(json!(flow("fill", false))),
    )
    .await;
    assert_eq!(
        get_ok(&e.app, "/api/flows").await[0]["schedule"],
        Value::Null
    );
    let (s, v) = call(
        &e.app,
        "PUT",
        "/api/flows/id-fill/schedule",
        Some(json!({"schedule": "daily 25:00"})),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    let (s, v) = call(
        &e.app,
        "PUT",
        "/api/flows/id-fill/schedule",
        Some(json!({"schedule": "Daily 09:30"})),
    )
    .await;
    assert_eq!(
        (s, &v["schedule"]),
        (StatusCode::OK, &json!("daily 09:30")),
        "{v}"
    );
    assert_eq!(
        get_ok(&e.app, "/api/flows").await[0]["schedule"],
        "daily 09:30"
    );
    let file = std::fs::read_to_string(e.ui.svc.schedules_file()).unwrap();
    assert!(
        file.contains("[fill]") && file.contains("daily 09:30"),
        "{file}"
    );
    call(
        &e.app,
        "PUT",
        "/api/flows/id-fill/schedule",
        Some(json!({"schedule": null})),
    )
    .await;
    assert_eq!(
        get_ok(&e.app, "/api/flows").await[0]["schedule"],
        Value::Null
    );

    // A run streams its steps and leaves a recap.
    let (_, v) = call(
        &e.app,
        "POST",
        "/api/flows/id-fill/run",
        Some(json!({"vars": {"q": "a"}})),
    )
    .await;
    let run_id = v["run_id"].as_str().unwrap().to_string();
    wait_for(&e.app, &format!("/api/runs/{run_id}"), |v| {
        v["status"] == "done"
    })
    .await;
    events.collect_until(&["run_step", "run_recap"]).await;
    let r = get_ok(&e.app, "/api/recaps").await;
    assert_eq!(r["recaps"][0]["flow"], "fill", "{r}");

    let (s, v) = call(&e.app, "POST", "/api/stop", None).await;
    assert_eq!((s, v), (StatusCode::OK, json!({"stopped": true})));
    let r = e.ui.svc.handle(press_tab("x")).await;
    assert!(r.error.as_deref().unwrap().contains("stopped"), "{r:?}");
}

fn summary_mock() -> Value {
    // flows.json holds FlowDetail; the summary shape is the documented one.
    json!({"id": "", "name": "", "version": 1, "url_patterns": [""], "vars": [""], "step_count": 1,
           "runs": 0, "last_run_at": null, "updated_at": 1})
}

#[tokio::test]
async fn denying_stops_the_run_before_submit() {
    let e = env("ui-deny").await;
    call(
        &e.app,
        "POST",
        "/api/flows/import",
        Some(json!(flow("apply", true))),
    )
    .await;
    let (_, v) = call(
        &e.app,
        "POST",
        "/api/flows/id-apply/run",
        Some(json!({"vars": {"q": "x"}})),
    )
    .await;
    let run_id = v["run_id"].as_str().unwrap().to_string();
    let pending = wait_for(&e.app, "/api/confirmations", |v| {
        v.as_array().is_some_and(|a| !a.is_empty())
    })
    .await;
    let path = format!("/api/confirmations/{}", pending[0]["id"].as_str().unwrap());
    call(&e.app, "POST", &path, Some(json!({"decision": "deny"}))).await;
    let run = wait_for(&e.app, &format!("/api/runs/{run_id}"), |v| {
        v["status"] == "stopped"
    })
    .await;
    assert_eq!(e.fake.acts.lock().unwrap().len(), 1);
    assert_eq!(
        run["steps"].as_array().unwrap().last().unwrap()["status"],
        "denied"
    );
}

#[tokio::test]
async fn stopping_a_run_denies_its_confirmation() {
    let e = env("ui-stop").await;
    call(
        &e.app,
        "POST",
        "/api/flows/import",
        Some(json!(flow("apply", true))),
    )
    .await;
    let (_, v) = call(
        &e.app,
        "POST",
        "/api/flows/id-apply/run",
        Some(json!({"vars": {"q": "x"}})),
    )
    .await;
    let run_id = v["run_id"].as_str().unwrap().to_string();
    wait_for(&e.app, "/api/confirmations", |v| {
        v.as_array().is_some_and(|a| !a.is_empty())
    })
    .await;
    let (s, run) = call(
        &e.app,
        "POST",
        &format!("/api/runs/{run_id}/stop"),
        Some(json!({})),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(run["status"], "stopped");
    assert_eq!(get_ok(&e.app, "/api/confirmations").await, json!([]));
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(
        e.fake.acts.lock().unwrap().len(),
        1,
        "submit ran after stop"
    );
    let (s, _) = call(&e.app, "POST", "/api/runs/nope/stop", Some(json!({}))).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn flows_detail_export_delete_and_usage() {
    let e = env("ui-flows").await;
    call(
        &e.app,
        "POST",
        "/api/flows/import",
        Some(json!(flow("fill", false))),
    )
    .await;
    let list = get_ok(&e.app, "/api/flows").await;
    assert_eq!(list[0]["step_count"], 1);
    same_shape(&list[0], &summary_mock(), "FlowSummary");
    let detail = get_ok(&e.app, "/api/flows/id-fill").await;
    same_shape(&detail, &mock("flows")[0], "FlowDetail");
    let exported = get_ok(&e.app, "/api/flows/id-fill/export").await;
    let f: Flow = serde_json::from_value(exported).unwrap();
    assert_eq!(f, flow("fill", false));

    let (_, v) = call(
        &e.app,
        "POST",
        "/api/flows/id-fill/run",
        Some(json!({"vars": {"q": "a"}})),
    )
    .await;
    let run_id = v["run_id"].as_str().unwrap().to_string();
    wait_for(&e.app, &format!("/api/runs/{run_id}"), |v| {
        v["status"] == "done"
    })
    .await;
    let usage = get_ok(&e.app, "/api/usage?days=7").await;
    same_shape(&usage, &mock("usage"), "Usage");
    assert_eq!(usage["by_day"].as_array().unwrap().len(), 7);
    assert_eq!(usage["by_task"][0]["runs"], 1);
    assert_eq!(usage["by_task"][0]["replay_steps"], 1);
    assert_eq!(get_ok(&e.app, "/api/flows").await[0]["runs"], 1);

    let (s, v) = call(&e.app, "DELETE", "/api/flows/id-fill", None).await;
    assert_eq!((s, v), (StatusCode::OK, json!({"id": "id-fill"})));
    let (s, _) = call(&e.app, "GET", "/api/flows/id-fill", None).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let (s, _) = call(
        &e.app,
        "POST",
        "/api/flows/import",
        Some(json!({"bogus": 1})),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn settings_round_trip_rejects_literal_keys() {
    let e = env("ui-settings").await;
    let s = get_ok(&e.app, "/api/settings").await;
    assert_eq!(s["providers"], json!([]));
    let mut body = mock("settings");
    body["providers"][0]["api_key"] = json!("sk-literal-key");
    let (code, v) = call(&e.app, "PUT", "/api/settings", Some(body.clone())).await;
    assert_eq!(code, StatusCode::BAD_REQUEST, "{v}");
    assert!(!e.paths.config_file().exists());
    body["providers"][0]["api_key"] = json!("env:ANTHROPIC_API_KEY");
    // The guard's pattern syntax: a scheme-less `*.` wildcard, not `https://*.x`.
    body["allowlist"]["default_origins"][3] = json!("*.substack.com");
    // Upload folders: never the root, only existing folders.
    body["upload_dirs"] = json!(["/"]);
    let (code, v) = call(&e.app, "PUT", "/api/settings", Some(body.clone())).await;
    assert_eq!(code, StatusCode::BAD_REQUEST, "{v}");
    assert!(v.to_string().contains("too broad"), "{v}");
    // Nor Druzhe's own folders.
    body["upload_dirs"] = json!([e.paths.data_dir]);
    let (code, v) = call(&e.app, "PUT", "/api/settings", Some(body.clone())).await;
    assert_eq!(code, StatusCode::BAD_REQUEST, "{v}");
    let uploads = e.paths.data_dir.parent().unwrap().join("uploads");
    std::fs::create_dir_all(&uploads).unwrap();
    body["upload_dirs"] = json!([uploads]);
    // The guard has no ask-on-new-origin mode; the flag reads back false.
    let (code, v) = call(&e.app, "PUT", "/api/settings", Some(body)).await;
    assert_eq!(code, StatusCode::OK, "{v}");
    same_shape(&v, &mock("settings"), "Settings");
    assert_eq!(v["upload_dirs"], json!([uploads]));
    assert_eq!(
        e.ui.svc.live_config().guard.upload_dirs,
        std::slice::from_ref(&uploads)
    );
    let written = Config::load(&e.paths.config_file()).unwrap();
    assert_eq!(
        written.tiers.top.as_deref(),
        Some("anthropic/claude-sonnet-5-5")
    );
    assert_eq!(get_ok(&e.app, "/api/settings").await, v);
}

#[tokio::test]
async fn overview_counts_mcp_calls_and_the_toggle_is_a_setting() {
    let e = env("ui-overview").await;
    let (code, _) = call(&e.app, "GET", "/api/overview?period=week", None).await;
    assert_eq!(code, StatusCode::BAD_REQUEST);
    let empty = get_ok(&e.app, "/api/overview").await;
    assert_eq!(empty["period"], "30d");
    assert_eq!(empty["tiles"]["tasks"]["total"], 0);
    assert_eq!(empty["tiles"]["approvals"]["median_answer_ms"], Value::Null);
    assert_eq!(empty["by_day"].as_array().unwrap().len(), 30);
    // This process has no agent env: no agent logs are read.
    assert_eq!(empty["usage_source"], "estimate");
    // Logged now, like a real call: a minute ago is yesterday for the first minute of a day.
    let line = crate::overview::CallLine {
        ts_ms: now_ms(),
        session: "s".into(),
        client: Some("claude-code".into()),
        tool: "read".into(),
        duration_ms: 500,
        out_chars: 400,
        ok: true,
    };
    crate::overview::append(&e.paths.calls_log(), &line).unwrap();
    let v = get_ok(&e.app, "/api/overview?period=today").await;
    let t = &v["tasks"][0];
    assert_eq!(
        (t["agent"].as_str(), t["tokens_in"].as_u64()),
        (Some("Claude Code"), Some(100))
    );
    assert_eq!(t["estimated"], true);

    assert_eq!(
        get_ok(&e.app, "/api/settings").await["read_agent_logs"],
        true
    );
    let mut body = get_ok(&e.app, "/api/settings").await;
    body["read_agent_logs"] = json!(false);
    let (code, v) = call(&e.app, "PUT", "/api/settings", Some(body)).await;
    assert_eq!(code, StatusCode::OK, "{v}");
    assert_eq!(v["read_agent_logs"], false);
    assert!(
        !Config::load(&e.paths.config_file())
            .unwrap()
            .usage
            .read_agent_logs
    );

    // The native dialog is off unless asked for; the switch is saved like the others.
    assert_eq!(v["native_dialog"], false);
    let mut body = v.clone();
    body["native_dialog"] = json!(true);
    let (code, v) = call(&e.app, "PUT", "/api/settings", Some(body)).await;
    assert_eq!(code, StatusCode::OK, "{v}");
    assert_eq!(v["native_dialog"], true);
    assert!(
        Config::load(&e.paths.config_file())
            .unwrap()
            .approvals
            .native_dialog
    );
}

#[tokio::test]
async fn permissions_are_settings_and_the_profile_is_edited_by_key() {
    let e = env("ui-permissions").await;
    let mut body = get_ok(&e.app, "/api/settings").await;
    assert_eq!(body["approvals_mode"], "ask");
    assert_eq!(body["agents"].as_array().unwrap().len(), 7);
    body["approvals_mode"] = json!("off");
    body["trusted_sites"] = json!(["shop.test"]);
    body["agents"][1]["access"] = json!("read");
    let (code, v) = call(&e.app, "PUT", "/api/settings", Some(body.clone())).await;
    assert_eq!(code, StatusCode::OK, "{v}");
    assert_eq!(
        (
            v["approvals_mode"].as_str(),
            v["agents"][1]["access"].as_str()
        ),
        (Some("off"), Some("read"))
    );
    let c = e.ui.svc.live_config();
    assert_eq!(c.approvals.mode, crate::config::ApprovalMode::Off);
    assert_eq!(c.access("codex"), crate::config::Access::Read);
    body["trusted_sites"] = json!(["https://*.bad"]);
    let (code, _) = call(&e.app, "PUT", "/api/settings", Some(body)).await;
    assert_eq!(code, StatusCode::BAD_REQUEST);

    // A dashboard page loaded before approvals were turned off elsewhere saves only what
    // it changed: its stale "ask" is not sent, so approvals stay off.
    let stale = get_ok(&e.app, "/api/settings").await;
    e.ui.svc
        .put_permissions(json!({"approvals_mode": "ask"}))
        .unwrap();
    e.ui.svc
        .put_permissions(json!({"approvals_mode": "off"}))
        .unwrap();
    let mut save = stale.clone();
    for k in [
        "approvals_mode",
        "trusted_sites",
        "agents",
        "native_dialog",
        "upload_dirs",
    ] {
        save.as_object_mut().unwrap().remove(k);
    }
    save["read_agent_logs"] = json!(false);
    let (code, v) = call(&e.app, "PUT", "/api/settings", Some(save)).await;
    assert_eq!(code, StatusCode::OK, "{v}");
    assert_eq!(v["approvals_mode"], "off");

    // Values only one at a time, by key; the lists carry names.
    let (code, v) = call(
        &e.app,
        "PUT",
        "/api/profile/phone",
        Some(json!({"value": "+380 1"})),
    )
    .await;
    assert_eq!(code, StatusCode::OK, "{v}");
    assert!(v["keys"].as_array().unwrap().contains(&json!("phone")));
    assert!(!v.to_string().contains("+380"));
    assert!(
        !get_ok(&e.app, "/api/settings")
            .await
            .to_string()
            .contains("+380")
    );
    assert_eq!(
        get_ok(&e.app, "/api/profile/phone").await["value"],
        "+380 1"
    );
    assert!(e.ui.svc.profile_keys().contains(&"phone".to_string()));
    let (code, _) = call(&e.app, "DELETE", "/api/profile/phone", None).await;
    assert_eq!(code, StatusCode::OK);
    let (code, _) = call(&e.app, "GET", "/api/profile/phone", None).await;
    assert_eq!(code, StatusCode::BAD_REQUEST);
    let (code, _) = call(
        &e.app,
        "PUT",
        "/api/profile/a%20b",
        Some(json!({"value": "x"})),
    )
    .await;
    assert_eq!(code, StatusCode::BAD_REQUEST);
}

fn press_tab(id: &str) -> crate::api::Request {
    serde_json::from_value(json!({"id": id, "action": "act",
        "step": {"action": "press", "key": "Tab"}}))
    .unwrap()
}

#[tokio::test]
async fn saved_allowlist_applies_without_a_restart() {
    // M5: the guard reads the allowlist saved from the dashboard on the next action.
    let e = env("ui-live").await;
    assert!(e.ui.svc.handle(press_tab("1-1")).await.success);
    let mut body = mock("settings");
    for p in body["providers"].as_array_mut().unwrap() {
        p["api_key"] = Value::Null;
    }
    body["allowlist"]["default_origins"] = json!(["only.test"]);
    // The mock's upload folders exist only on some machines; absent keeps the current list.
    body.as_object_mut().unwrap().remove("upload_dirs");
    let (code, v) = call(&e.app, "PUT", "/api/settings", Some(body)).await;
    assert_eq!(code, StatusCode::OK, "{v}");
    let r = e.ui.svc.handle(press_tab("1-2")).await;
    assert!(!r.success, "shop.test is off the new allowlist: {r:?}");
    assert_eq!(
        e.ui.svc.live_config().tiers.top.as_deref(),
        Some("anthropic/claude-sonnet-5-5")
    );
}

#[tokio::test]
async fn a_mode_change_says_it_needs_a_restart() {
    // M5: the Chrome mode is read at startup, so a new one applies after a restart.
    let e = env("ui-restart").await;
    let c = get_ok(&e.app, "/api/connection").await;
    assert!(c.get("restart_required").is_none(), "{c}");
    let (s, c) = call(
        &e.app,
        "PUT",
        "/api/connection",
        Some(json!({"mode": "extension"})),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(c["restart_required"], true, "{c}");
}

#[tokio::test]
async fn a_withdrawn_confirmation_leaves_the_list_and_cannot_be_approved() {
    // M6 follow-up: a stopped run's question must not stay answerable.
    let e = env("ui-withdrawn").await;
    let confirm = e.ui.svc.confirm();
    let ask = tokio::spawn(async move {
        confirm
            .confirm(&bagent_core::ConfirmRequest {
                learned: None,
                summary: "click \"Pay\"".into(),
                origin: "https://shop.test".into(),
                reason: "payment".into(),
                action: Action::Press {
                    key: "Enter".into(),
                },
                run_id: None,
                task_id: "t".into(),
                sending: None,
                revealed: None,
            })
            .await
    });
    let pending = wait_for(&e.app, "/api/confirmations", |v| {
        v.as_array().is_some_and(|a| !a.is_empty())
    })
    .await;
    let path = format!("/api/confirmations/{}", pending[0]["id"].as_str().unwrap());
    ask.abort();
    let _ = ask.await;
    let (s, _) = call(&e.app, "POST", &path, Some(json!({"decision": "approve"}))).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    assert_eq!(get_ok(&e.app, "/api/confirmations").await, json!([]));
}

#[tokio::test]
async fn connection_status_and_mode() {
    let e = env("ui-conn").await;
    let c = get_ok(&e.app, "/api/connection").await;
    // The ext-v2 shape; compare with webui/mock once it
    // follows.
    let shape = json!({
        "mode": "auto_connect", "status": "connected", "chrome": null,
        "extension": {"connected": false, "version": null, "last_seen": null, "host_installed": false},
        "tabs": [],
    });
    same_shape(&c, &shape, "Connection");
    assert!(c.get("pairing_required").is_none(), "{c}");
    assert_eq!(c["status"], "connected");
    let (s, c) = call(
        &e.app,
        "PUT",
        "/api/connection",
        Some(json!({"mode": "extension"})),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(c["mode"], "extension");
    let (s, _) = call(
        &e.app,
        "PUT",
        "/api/connection",
        Some(json!({"mode": "telepathy"})),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    for gone in ["/api/connection/pair", "/api/connection/unpair"] {
        let (s, _) = call(&e.app, "POST", gone, Some(json!({}))).await;
        assert_eq!(s, StatusCode::NOT_FOUND, "{gone}");
    }
    let (s, _) = call(&e.app, "GET", "/api/runs/x/screenshot", None).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn host_actions_from_other_clients_show_as_runs() {
    let e = env("ui-host").await;
    let r =
        e.ui.svc
            .handle(
                serde_json::from_value(json!({"id": "77-1", "action": "act",
            "step": {"action": "press", "key": "Tab"}}))
                .unwrap(),
            )
            .await;
    assert!(r.success, "{r:?}");
    let list = wait_for(&e.app, "/api/runs", |v| {
        v.as_array().is_some_and(|a| !a.is_empty())
    })
    .await;
    assert_eq!(list[0]["mode"], "host");
    assert_eq!(list[0]["status"], "running");
    let cur = get_ok(&e.app, "/api/runs/current").await;
    assert_eq!(cur["run"]["steps"][0]["action"]["key"], "Tab");
}

/// Reads `path` as an event stream in the background.
async fn stream(app: &Router, path: &str) -> EventLog {
    let r = req("GET", path).body(Body::empty()).unwrap();
    let resp = app.clone().oneshot(r).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let log = Arc::new(std::sync::Mutex::new(String::new()));
    let sink = log.clone();
    let mut body = resp.into_body();
    tokio::spawn(async move {
        while let Some(Ok(frame)) = body.frame().await {
            if let Some(d) = frame.data_ref() {
                sink.lock().unwrap().push_str(&String::from_utf8_lossy(d));
            }
        }
    });
    EventLog(log)
}

/// Makes a live host run so `/api/runs/current` has one.
async fn start_run(e: &Env) -> String {
    let r =
        e.ui.svc
            .handle(
                serde_json::from_value(json!({"id": "88-1", "action": "act",
            "step": {"action": "press", "key": "Tab"}}))
                .unwrap(),
            )
            .await;
    assert!(r.success, "{r:?}");
    let cur = wait_for(&e.app, "/api/runs/current", |v| !v["run"].is_null()).await;
    cur["run"]["id"].as_str().unwrap().to_string()
}

#[tokio::test]
async fn screencast_streams_frames_only_while_watched() {
    let e = env("ui-cast").await;
    let no_token = HttpRequest::builder()
        .uri("/api/runs/current/screencast")
        .header(header::HOST, format!("127.0.0.1:{PORT}"))
        .body(Body::empty())
        .unwrap();
    assert_eq!(send_raw(&e.app, no_token).await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(e.cdp.count("Page.startScreencast"), 0);

    let r = req("GET", "/api/runs/current/screencast")
        .body(Body::empty())
        .unwrap();
    let resp = e.app.clone().oneshot(r).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let mut body = resp.into_body();
    until(|| e.cdp.count("Page.startScreencast") == 1).await;
    let data = jpeg(8, 8, 50);
    e.cdp.frame(1, &data);
    let mut text = String::new();
    while !text.contains("\n\n") {
        let f = tokio::time::timeout(Duration::from_secs(2), body.frame())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        if let Some(d) = f.data_ref() {
            text.push_str(&String::from_utf8_lossy(d));
        }
    }
    assert!(text.starts_with("event: frame\n"), "{text}");
    let line = text.lines().find_map(|l| l.strip_prefix("data: ")).unwrap();
    let v: Value = serde_json::from_str(line).unwrap();
    assert_eq!(v["jpeg"], data);
    drop(body);
    until(|| e.cdp.count("Page.stopScreencast") == 1).await;
}

#[tokio::test]
async fn screenshot_is_the_latest_frame_of_the_current_run() {
    let e = env("ui-shot").await;
    let id = start_run(&e).await;
    let (s, _) = call(&e.app, "GET", &format!("/api/runs/{id}/screenshot"), None).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let _log = stream(&e.app, "/api/runs/current/screencast").await;
    until(|| e.cdp.count("Page.startScreencast") == 1).await;
    let data = jpeg(8, 8, 90);
    e.cdp.frame(1, &data);
    until(|| e.ui.live.latest().is_some()).await;
    let r = req("GET", &format!("/api/runs/{id}/screenshot"))
        .body(Body::empty())
        .unwrap();
    let (s, h, bytes) = send_raw(&e.app, r).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(h[header::CONTENT_TYPE], "image/jpeg");
    assert_eq!(
        bytes,
        crate::record::frame_jpeg(&e.ui.live.latest().unwrap().0).unwrap()
    );
    let run = get_ok(&e.app, "/api/runs/current").await;
    assert_eq!(run["run"]["has_screenshot"], true);
}

#[tokio::test]
async fn recordings_are_served_by_run_id() {
    let e = env("ui-rec").await;
    let (s, _) = call(&e.app, "GET", "/api/runs/r1/recording", None).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    std::fs::create_dir_all(e.ui.live.dir()).unwrap();
    std::fs::write(e.ui.live.dir().join("r1.gif"), b"GIF89a-test").unwrap();
    let r = req("GET", "/api/runs/r1/recording")
        .body(Body::empty())
        .unwrap();
    let (s, h, bytes) = send_raw(&e.app, r).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(h[header::CONTENT_TYPE], "image/gif");
    assert_eq!(bytes, b"GIF89a-test");
    let (s, _) = call(&e.app, "GET", "/api/runs/..%2Fx/recording", None).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn a_linked_extension_shows_connected_with_its_tabs() {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    let dir = temp_dir("ui-link");
    let paths = Paths {
        config_dir: dir.join("c"),
        data_dir: dir.join("d"),
        runtime_dir: dir.join("r"),
    };
    let svc = Arc::new(Service::open(paths, Config::default()).await.unwrap());
    // As `ui::run` does.
    svc.set_ui_port(PORT);
    let ui = Ui::new(svc.clone(), svc.store(), TOKEN.into(), PORT);
    let app = ui.router();
    let c = get_ok(&app, "/api/connection").await;
    assert_eq!(c["extension"]["connected"], false, "{c}");
    assert_eq!(c["status"], "disconnected", "{c}");

    let (ours, theirs) = tokio::io::duplex(1 << 16);
    let (r, w) = tokio::io::split(theirs);
    let relay = svc.relay();
    tokio::spawn(async move { relay.serve(r, w).await });
    let (r, mut w) = tokio::io::split(ours);
    let mut lines = BufReader::new(r).lines();
    w.write_all(b"{\"type\":\"hello\",\"ext_version\":\"0.2.0\"}\n")
        .await
        .unwrap();
    assert!(
        lines
            .next_line()
            .await
            .unwrap()
            .unwrap()
            .contains("welcome")
    );
    let ext = tokio::spawn(async move {
        // The settings and versions come right after the welcome.
        for push in ["\"settings\"", "\"update\""] {
            let l = lines.next_line().await.unwrap().unwrap();
            assert!(l.contains(push), "{l}");
        }
        let l = lines.next_line().await.unwrap().unwrap();
        assert!(l.contains("list_tabs"), "{l}");
        let tabs = json!({"type": "tabs", "tabs": [
            {"id": 7, "url": "https://en.wikipedia.org/", "title": "W", "active": true},
            {"id": 8, "url": format!("http://127.0.0.1:{PORT}/"), "title": "dash", "active": false},
        ]});
        w.write_all(format!("{tabs}\n").as_bytes()).await.unwrap();
        (lines, w)
    });
    let c = get_ok(&app, "/api/connection").await;
    assert_eq!(c["status"], "connected", "{c}");
    assert_eq!(c["extension"]["connected"], true, "{c}");
    assert_eq!(c["extension"]["version"], "0.2.0", "{c}");
    // Our own dashboard tab is never offered.
    assert_eq!(
        c["tabs"],
        json!([{"id": "7", "url": "https://en.wikipedia.org/", "title": "W", "active": true, "owner": null, "name": null}])
    );
    let _link = ext.await.unwrap();
}

/// One audit line for `task`, under daemon run `run_id` when given.
fn audit_line(e: &Env, task: &str, run_id: Option<&str>) {
    let mut a = AuditEntry::now(
        task,
        "https://shop.test",
        &Action::Press { key: "Tab".into() },
        bagent_guard::AuditDecision::Allowed,
    );
    a.run_id = run_id.map(String::from);
    AuditLog::open(&e.paths.audit_log())
        .unwrap()
        .record(&a)
        .unwrap();
    e.ui.ingest_audit();
}

fn run_by_task(list: &Value, task: &str) -> String {
    list.as_array()
        .unwrap()
        .iter()
        .find(|r| r["task"] == task)
        .unwrap_or_else(|| panic!("no {task} run in {list}"))["id"]
        .as_str()
        .unwrap()
        .to_string()
}

#[tokio::test]
async fn stop_cancels_the_daemon_run_or_answers_409() {
    // M14: a CLI replay ("77-1") is stopped by its daemon run id, not the dashboard's "r-N";
    // host actions have nothing to cancel, so Stop says so instead of faking "stopped".
    let e = env("ui-stop2").await;
    let (_, cancel) = e.ui.svc.start_run("77-1");
    audit_line(&e, "flow:apply", Some("77-1"));
    audit_line(&e, "act:9-1", None);
    let list = get_ok(&e.app, "/api/runs").await;
    let (replay, host) = (
        run_by_task(&list, "flow: apply"),
        run_by_task(&list, "host actions"),
    );

    let (s, v) = call(
        &e.app,
        "POST",
        &format!("/api/runs/{host}/stop"),
        Some(json!({})),
    )
    .await;
    assert_eq!(s, StatusCode::CONFLICT, "{v}");
    assert_eq!(
        get_ok(&e.app, &format!("/api/runs/{host}")).await["status"],
        "running"
    );

    let (s, v) = call(
        &e.app,
        "POST",
        &format!("/api/runs/{replay}/stop"),
        Some(json!({})),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["status"], "stopped");
    assert!(cancel.load(std::sync::atomic::Ordering::SeqCst));

    // Its recording is named by the daemon run id.
    std::fs::create_dir_all(e.ui.live.dir()).unwrap();
    std::fs::write(e.ui.live.dir().join("77-1.gif"), b"GIF89a-run").unwrap();
    let r = req("GET", &format!("/api/runs/{replay}/recording"))
        .body(Body::empty())
        .unwrap();
    let (s, _, bytes) = send_raw(&e.app, r).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(bytes, b"GIF89a-run");
}

#[tokio::test]
async fn usage_counts_every_agent_run_once_with_output_tokens() {
    // L18: `druzhe run` tasks show with their full usage; their replay's runs row (which
    // lacks failed heal attempts) is not counted again.
    let e = env("ui-usage2").await;
    let f = flow("fill", false);
    e.ui.store.insert(&f).await.unwrap();
    let now = (now_ms() / 1000) as i64;
    let row = |llm_calls| bagent_flow::RunRecord {
        id: None,
        flow_id: f.id.clone(),
        flow_version: 1,
        started_at: now,
        finished_at: Some(now),
        ok: false,
        llm_calls,
        tokens: 0,
        cost_usd: 0.0,
        healed_steps: 0,
        error: None,
    };
    let mine = e.ui.store.record_run(&row(0)).await.unwrap();
    e.ui.store.record_run(&row(0)).await.unwrap();
    let line = json!({
        "run_id": "55-1", "flow": "fill", "flow_id": f.id, "flow_run_id": mine,
        "status": "failed", "started_at": now, "finished_at": now, "llm_calls": 4,
        "input_tokens": 100, "output_tokens": 40, "cache_read_tokens": 10,
        "cache_write_tokens": 0, "cost_usd": 0.01, "model_steps": 0, "replay_steps": 1,
    });
    std::fs::write(e.paths.agent_runs(), format!("{line}\n")).unwrap();
    let usage = get_ok(&e.app, "/api/usage?days=7").await;
    same_shape(&usage, &mock("usage"), "Usage");
    let tasks = usage["by_task"].as_array().unwrap();
    assert_eq!(tasks.len(), 2, "{tasks:?}");
    let agent = tasks.iter().find(|r| r["key"] == "agent-run-55-1").unwrap();
    assert_eq!(agent["label"], "run: fill");
    assert_eq!(
        (agent["llm_calls"].as_u64(), agent["output_tokens"].as_u64()),
        (Some(4), Some(40))
    );
    assert_eq!(agent["input_tokens"], 110);
    let today = usage["by_day"].as_array().unwrap().last().unwrap();
    assert_eq!(
        (today["runs"].as_u64(), today["output_tokens"].as_u64()),
        (Some(2), Some(40))
    );
}

fn plain_paths(name: &str) -> Paths {
    let dir = temp_dir(name);
    Paths {
        config_dir: dir.join("c"),
        data_dir: dir.join("d"),
        runtime_dir: dir.join("r"),
    }
}

async fn plain_svc(paths: &Paths) -> Arc<Service> {
    std::fs::create_dir_all(&paths.data_dir).unwrap();
    Arc::new(Service::from_parts(Parts {
        paths: paths.clone(),
        config: Config::default(),
        store: FlowStore::in_memory().await.unwrap(),
        audit: AuditLog::open(&paths.audit_log()).unwrap(),
        vault: Vault::from_toml("").unwrap(),
        confirm: crate::confirm::ConfirmHub::new(Duration::from_secs(30), vec![]),
    }))
}

async fn status_with(url: &str) -> reqwest::StatusCode {
    let (base, token) = url.split_once("/#token=").unwrap();
    reqwest::Client::new()
        .get(format!("{base}/api/status"))
        .bearer_auth(token)
        .send()
        .await
        .unwrap()
        .status()
}

#[tokio::test]
async fn ui_start_serves_the_dashboard_while_agents_use_the_daemon() {
    let paths = plain_paths("ui-start");
    let svc = plain_svc(&paths).await;
    let listener = daemon::bind(&paths.socket()).await.unwrap();
    tokio::spawn(daemon::serve(
        listener,
        svc.clone(),
        Duration::from_secs(60),
    ));
    let mut c = Client::connect(&paths.socket()).await.unwrap();

    // A daemon no agent uses exits when idle: it does not serve one.
    let r = c.call(Command::UiStart { port: 0 }).await.unwrap();
    assert!(r.error.unwrap().contains("druzhe stop"));

    // An agent's `druzhe mcp` session.
    svc.session_opened();
    let r = c.call(Command::UiStart { port: 0 }).await.unwrap();
    let url = r.data.unwrap()["url"].as_str().unwrap().to_string();
    assert_eq!(status_with(&url).await, reqwest::StatusCode::OK);
    assert_eq!(svc.dashboard_url().as_deref(), Some(url.as_str()));
    // The token is kept for a restart, readable only by the user.
    let token = url.split_once("#token=").unwrap().1;
    let f = token_file(&paths);
    assert_eq!(std::fs::read_to_string(&f).unwrap(), token);
    use std::os::unix::fs::PermissionsExt;
    assert_eq!(f.metadata().unwrap().permissions().mode() & 0o777, 0o600);

    // Asked again: the same dashboard.
    let r = c.call(Command::UiStart { port: 0 }).await.unwrap();
    assert_eq!(r.data.unwrap()["url"], url.as_str());
    // The process's own `ask_owner` path, as `druzhe ui` takes it.
    let got = ask_owner(&paths.socket(), 0).await.unwrap().unwrap();
    assert_eq!(got, url);
}

#[tokio::test]
async fn ui_does_not_ask_a_daemon_or_nobody() {
    let paths = plain_paths("ui-ask-none");
    assert!(ask_owner(&paths.socket(), 0).await.is_none());
    let svc = plain_svc(&paths).await;
    let listener = daemon::bind(&paths.socket()).await.unwrap();
    tokio::spawn(daemon::serve(listener, svc, Duration::from_secs(60)));
    assert!(ask_owner(&paths.socket(), 0).await.is_none());
}

#[tokio::test]
async fn a_dashboard_keeps_a_given_token() {
    let paths = plain_paths("ui-token");
    let svc = plain_svc(&paths).await;
    let d = serve_dashboard(svc, 0, Some("feedc0de".into()))
        .await
        .unwrap();
    assert!(d.url.ends_with("/#token=feedc0de"), "{}", d.url);
    assert_eq!(status_with(&d.url).await, reqwest::StatusCode::OK);
    let wrong = d.url.replace("feedc0de", "other");
    assert_eq!(status_with(&wrong).await, reqwest::StatusCode::UNAUTHORIZED);
    forget_dashboard(&paths);
    assert!(!token_file(&paths).exists() && !paths.ui_port_file().exists());
}

#[tokio::test]
async fn always_allow_from_the_dashboard_is_remembered_listed_and_forgotten() {
    let e = env("ui-learned").await;
    let click = |id: &str| {
        let svc = e.ui.svc.clone();
        let id = id.to_string();
        tokio::spawn(async move {
            svc.handle(
                serde_json::from_value(json!({"id": id, "action": "act",
                    "step": {"action": "click", "target": {"ref": "e2"}}}))
                .unwrap(),
            )
            .await
        })
    };
    let first = click("78-1");
    let pending = wait_for(&e.app, "/api/confirmations", |v| {
        v.as_array().is_some_and(|a| !a.is_empty())
    })
    .await;
    assert_eq!(
        pending[0]["learned"],
        "first time: Druzhe will learn what this does"
    );
    let path = format!("/api/confirmations/{}", pending[0]["id"].as_str().unwrap());
    let (s, v) = call(
        &e.app,
        "POST",
        &path,
        Some(json!({"decision": "approve", "remember": "allow"})),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert!(first.await.unwrap().success);

    let list = get_ok(&e.app, "/api/learned").await;
    assert_eq!(
        list,
        json!([{
            "key": "https://shop.test button \"submit\"",
            "origin": "https://shop.test", "role": "button", "name": "submit", "form": false,
            "kind": "ui_only", "last": null, "seen": 1, "user": "allow",
        }])
    );
    // Not asked again.
    assert!(click("78-2").await.unwrap().success);
    assert_eq!(get_ok(&e.app, "/api/confirmations").await, json!([]));

    let enc: String = list[0]["key"]
        .as_str()
        .unwrap()
        .bytes()
        .map(|b| match b {
            b'a'..=b'z' | b'0'..=b'9' | b'.' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect();
    let (s, _) = call(&e.app, "DELETE", &format!("/api/learned/{enc}"), None).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(get_ok(&e.app, "/api/learned").await, json!([]));
    let (s, _) = call(&e.app, "DELETE", &format!("/api/learned/{enc}"), None).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let (s, v) = call(
        &e.app,
        "POST",
        &path,
        Some(json!({"decision": "approve", "remember": "never"})),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
}

#[tokio::test]
async fn host_steps_show_how_long_they_took() {
    let e = env("ui-timings").await;
    let log = AuditLog::open(&e.paths.audit_log()).unwrap();
    let mut a = AuditEntry::now(
        "act:mcp-2",
        "https://shop.test",
        &Action::Press { key: "Tab".into() },
        bagent_guard::AuditDecision::Allowed,
    );
    a.attempt = true;
    log.record(&a).unwrap();
    log.record_timing(&bagent_guard::ToolTiming {
        ts_ms: a.ts_ms,
        task_id: "act:mcp-1".into(),
        tool: "snapshot".into(),
        duration_ms: 120,
        error: None,
    })
    .unwrap();
    let mut done = a.clone();
    done.attempt = false;
    done.ts_ms += 450;
    log.record(&done).unwrap();
    e.ui.ingest_audit();
    let list = get_ok(&e.app, "/api/runs").await;
    let id = run_by_task(&list, "host actions");
    let d = get_ok(&e.app, &format!("/api/runs/{id}")).await;
    let steps = d["steps"].as_array().unwrap();
    assert_eq!(steps.len(), 2, "{d}");
    assert_eq!(steps[0]["summary"], "snapshot");
    assert_eq!(steps[0]["duration_ms"], 120);
    assert_eq!(steps[1]["duration_ms"], 450);
}

#[tokio::test]
async fn agents_connect_and_disconnect_against_a_fake_home() {
    use crate::setup::Host;
    let e = env("ui-agents").await;
    // No env yet: the routes refuse rather than read this machine's configs.
    let (s, _) = call(&e.app, "GET", "/api/agents", None).await;
    assert_eq!(s, StatusCode::SERVICE_UNAVAILABLE);
    let fake = crate::agents::tests::fake_home(
        "ui-agents-home",
        &[Host::Claude, Host::Codex, Host::Gemini],
    );
    *lock(&e.ui.agent_env) = Some(fake.clone());

    let v = get_ok(&e.app, "/api/agents").await;
    assert_eq!(v["first_run"], true);
    let ids: Vec<_> = v["agents"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a["id"].clone())
        .collect();
    assert_eq!(
        ids,
        [
            json!("claude"),
            json!("codex"),
            json!("gemini"),
            json!("agy"),
            json!("cursor")
        ]
    );
    assert_eq!(v["agents"][0]["present"], true);
    assert_eq!(v["agents"][0]["mcp"], false);
    assert_eq!(v["agents"][3]["present"], false);
    same_shape(&v, &mock("agents"), "Agents");

    let (s, v) = call(&e.app, "POST", "/api/agents/connect", Some(json!({}))).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["first_run"], false);
    let results = v["results"].as_array().unwrap();
    assert_eq!(results.len(), 3, "only the present agents: {v}");
    assert!(results.iter().all(|r| r["mcp"] == "added"), "{v}");
    // No browser profile in the fake home: reported, not fatal.
    assert_eq!(v["native_host"]["ok"], false);
    for a in &v["agents"].as_array().unwrap()[..3] {
        assert_eq!(a["mcp"], true, "{a}");
        assert_eq!(a["skill"]["installed"], true, "{a}");
    }
    assert!(fake.home.join(".claude/skills/druzhe/SKILL.md").is_file());
    assert!(fake.home.join(".agents/skills/druzhe/SKILL.md").is_file());
    let audit = std::fs::read_to_string(e.paths.audit_log()).unwrap();
    assert_eq!(
        audit.matches("\"task_id\":\"connect agents\"").count(),
        5,
        "{audit}"
    );
    let runs = get_ok(&e.app, "/api/runs").await;
    let setup = runs
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["task"] == "connect agents");
    assert_eq!(setup.unwrap()["status"], "done", "{runs}");

    let (s, _) = call(&e.app, "POST", "/api/agents/disconnect", Some(json!({}))).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "disconnect names its agents");
    let (s, _) = call(
        &e.app,
        "POST",
        "/api/agents/connect",
        Some(json!({"hosts": ["nope"]})),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let (s, v) = call(
        &e.app,
        "POST",
        "/api/agents/disconnect",
        Some(json!({"hosts": ["claude", "codex", "gemini"]})),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert!(
        v["results"]
            .as_array()
            .unwrap()
            .iter()
            .all(|r| r["mcp"] == "removed"),
        "{v}"
    );
    assert!(!fake.home.join(".claude/skills/druzhe").exists());
    assert!(!fake.home.join(".agents/skills/druzhe").exists());
    // Onboarding happened once: no Welcome again.
    assert_eq!(get_ok(&e.app, "/api/agents").await["first_run"], false);
}
