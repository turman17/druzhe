//! Multi-tab in direct mode against a real Chrome: the agent opens two tabs of its own, acts
//! in each, switches between them and closes them, leaving the user's tab alone.
//! A saved two-tab flow replays the same way with no model calls.
//! Run: `CHROME_PATH=... cargo test -p bagent --test tabs_chrome -- --ignored`.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use bagent::api::{Command, Request};
use bagent::config::{Config, Paths};
use bagent::service::{Parts, Service};
use bagent_cdp::{CdpTransport, Chrome, WsTransport, find_chrome};
use bagent_core::{Action, Confirm, ConfirmRequest, Decision, Flow, Locator, Postcondition, Step};
use bagent_flow::FlowStore;
use bagent_guard::{AuditLog, Vault};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

fn sites() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/sites")
}

/// `FIXTURE_BASE_URL` (set by scripts/e2e.sh), else serves `fixtures/sites` on 127.0.0.1.
async fn base_url() -> String {
    if let Ok(u) = std::env::var("FIXTURE_BASE_URL") {
        return u;
    }
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((mut s, _)) = l.accept().await {
            tokio::spawn(async move {
                let mut buf = vec![0; 8192];
                let n = s.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let path = req.split_whitespace().nth(1).unwrap_or("/");
                let mut file = path
                    .split('?')
                    .next()
                    .unwrap()
                    .trim_start_matches('/')
                    .to_string();
                if file.is_empty() || file.ends_with('/') {
                    file.push_str("index.html");
                }
                let kind = match file.rsplit('.').next() {
                    Some("css") => "text/css",
                    Some("js") => "text/javascript",
                    _ => "text/html; charset=utf-8",
                };
                let (status, body) = match std::fs::read(sites().join(&file)) {
                    Ok(b) if !file.contains("..") => ("200 OK", b),
                    _ => ("404 Not Found", b"not found".to_vec()),
                };
                let head = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: {kind}\r\n\
                     Content-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = s.write_all(head.as_bytes()).await;
                let _ = s.write_all(&body).await;
            });
        }
    });
    format!("http://127.0.0.1:{port}")
}

struct Deny;

#[async_trait]
impl Confirm for Deny {
    async fn confirm(&self, _: &ConfirmRequest) -> bagent_core::Result<Decision> {
        Ok(Decision::Deny)
    }
}

async fn ok(svc: &Service, cmd: Command) -> Value {
    let r = svc
        .handle(Request {
            id: String::new(),
            cmd,
        })
        .await;
    assert!(r.success, "{r:?}");
    r.data.unwrap()
}

async fn fill(svc: &Service, css: &str, value: &str) {
    ok(
        svc,
        Command::Act {
            step: Action::Fill {
                target: Locator::css(css).into(),
                value: value.into(),
            },
            allow: vec![],
            generation: None,
        },
    )
    .await;
}

async fn has_value(svc: &Service, css: &str, value: &str) -> bool {
    let cond = Postcondition::ValueEquals {
        target: Locator::css(css),
        value: value.into(),
    };
    svc.browser().await.unwrap().check(&cond).await.unwrap()
}

async fn page_urls(t: &dyn CdpTransport) -> Vec<String> {
    let v = t.send(None, "Target.getTargets", json!({})).await.unwrap();
    v["targetInfos"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|i| i["type"] == "page")
        .map(|i| i["url"].as_str().unwrap().to_string())
        .collect()
}

/// A headless Chrome and a service attached (directly) to its first tab, the user's.
async fn attached(name: &str) -> (Chrome, Service, String) {
    let bin = find_chrome().expect("no Chrome found; set CHROME_PATH");
    let chrome = Chrome::launch(&bin, true).await.unwrap();
    let dir = std::env::temp_dir().join(format!("bagent-{name}-chrome-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let paths = Paths {
        config_dir: dir.join("c"),
        data_dir: dir.join("d"),
        runtime_dir: dir.join("r"),
    };
    std::fs::create_dir_all(&paths.data_dir).unwrap();
    let svc = Service::from_parts(Parts {
        paths: paths.clone(),
        config: Config::default(),
        store: FlowStore::in_memory().await.unwrap(),
        audit: AuditLog::open(&paths.audit_log()).unwrap(),
        vault: Vault::from_toml("").unwrap(),
        confirm: Arc::new(Deny),
    });
    svc.set_host_overlay(true).await;
    // The user's tab: attached, so the connection exists.
    let user = ok(
        &svc,
        Command::Attach {
            ws_url: Some(chrome.ws_url().to_string()),
            port: None,
            user_data_dir: None,
            extension: false,
            tab: None,
        },
    )
    .await["tab"]["id"]
        .as_str()
        .unwrap()
        .to_string();
    chrome.cover_if_asked().await.unwrap();
    (chrome, svc, user)
}

#[tokio::test]
#[ignore = "needs Chrome (CHROME_PATH)"]
async fn the_agent_works_in_two_tabs_of_its_own_and_closes_them() {
    let base = base_url().await;
    let (chrome, svc, user) = attached("tabs").await;

    let form = ok(
        &svc,
        Command::TabOpen {
            url: format!("{base}/ats/"),
            new: false,
            name: None,
            keep: false,
        },
    )
    .await;
    let form = form["tab"]["id"].as_str().unwrap().to_string();
    fill(&svc, "#first_name", "Ada").await;
    let editor = ok(
        &svc,
        Command::TabOpen {
            url: format!("{base}/editor/"),
            new: false,
            name: None,
            keep: false,
        },
    )
    .await;
    let editor = editor["tab"]["id"].as_str().unwrap().to_string();
    fill(&svc, "#title", "Hello").await;

    let tabs = ok(&svc, Command::Tabs).await;
    assert_eq!(tabs["current"], editor.as_str());
    let owner = |id: &str| {
        tabs["tabs"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["id"] == id)
            .map(|t| t["owner"].clone())
    };
    assert_eq!(owner(&form), Some(json!("agent")));
    assert_eq!(owner(&editor), Some(json!("agent")));
    assert_eq!(owner(&user), Some(json!("user")));

    // Each tab kept its own state.
    ok(
        &svc,
        Command::TabSwitch {
            tab_id: form.clone(),
        },
    )
    .await;
    assert!(has_value(&svc, "#first_name", "Ada").await);
    ok(
        &svc,
        Command::TabSwitch {
            tab_id: editor.clone(),
        },
    )
    .await;
    assert!(has_value(&svc, "#title", "Hello").await);

    // The user's tab is not the agent's to close.
    let r = svc
        .handle(Request {
            id: String::new(),
            cmd: Command::TabClose {
                tab_id: user.clone(),
            },
        })
        .await;
    assert!(!r.success);
    ok(&svc, Command::TabClose { tab_id: editor }).await;
    ok(&svc, Command::TabClose { tab_id: form }).await;

    let t = WsTransport::connect(chrome.ws_url()).await.unwrap();
    let urls = page_urls(&t).await;
    assert!(
        !urls
            .iter()
            .any(|u| u.contains("/ats/") || u.contains("/editor/")),
        "{urls:?}"
    );
    assert!(!urls.is_empty(), "the user's tab is still open");
}

fn step(action: Action, url_has: Option<&str>) -> Step {
    Step {
        action,
        locators: vec![],
        postcondition: url_has.map(|u| Postcondition::UrlMatches(format!("*{u}*"))),
        irreversible: false,
        note: None,
    }
}

fn fill_step(css: &str, value: &str) -> Step {
    step(
        Action::Fill {
            target: Locator::css(css).into(),
            value: value.into(),
        },
        None,
    )
}

#[tokio::test]
#[ignore = "needs Chrome (CHROME_PATH)"]
async fn a_two_tab_flow_replays_with_no_model_calls() {
    let base = base_url().await;
    let (chrome, svc, user) = attached("tabs-replay").await;
    let flow = Flow {
        id: "two-tabs".into(),
        name: "two tabs".into(),
        version: 1,
        url_patterns: vec![format!("{base}/*")],
        vars: vec![],
        steps: vec![
            step(
                Action::Navigate {
                    url: format!("{base}/ats/"),
                },
                Some("/ats/"),
            ),
            step(
                Action::OpenTab {
                    url: format!("{base}/editor/"),
                    tab: "t2".into(),
                },
                Some("/editor/"),
            ),
            fill_step("#title", "Hello"),
            step(Action::SwitchTab { tab: "t1".into() }, Some("/ats/")),
            fill_step("#first_name", "Ada"),
            step(Action::CloseTab { tab: "t2".into() }, None),
        ],
        created_at: 0,
        updated_at: 0,
    };
    let json = serde_json::to_string(&flow).unwrap();
    ok(&svc, Command::FlowImport { json }).await;
    let r = ok(
        &svc,
        Command::FlowRun {
            name: "two tabs".into(),
            vars: Default::default(),
            allow: vec![],
        },
    )
    .await;
    assert_eq!(r["outcome"], "done", "{r}");
    assert_eq!(r["llm_calls"], 0);

    // t1 is the user's tab the run started in; it is current again and kept its fill.
    let tabs = ok(&svc, Command::Tabs).await;
    assert_eq!(tabs["current"], user.as_str());
    assert!(has_value(&svc, "#first_name", "Ada").await);
    let t = WsTransport::connect(chrome.ws_url()).await.unwrap();
    let urls = page_urls(&t).await;
    assert!(!urls.iter().any(|u| u.contains("/editor/")), "{urls:?}");
}
