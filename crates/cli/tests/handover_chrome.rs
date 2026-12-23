//! CAPTCHA handover against a real Chrome: the agent opens fixtures/sites/captcha, hands it to
//! the user (a stub stands in for the system notification, as no extension is linked), the
//! "user" passes the check, and the handover returns solved.
//! Run: `CHROME_PATH=... cargo test -p bagent --test handover_chrome -- --ignored`.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use bagent::api::{Command, Request};
use bagent::config::{Config, Paths};
use bagent::service::{Parts, Service};
use bagent_cdp::{CdpTransport, Chrome, WsTransport, find_chrome};
use bagent_core::{Confirm, ConfirmRequest, Decision};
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

#[tokio::test]
#[ignore = "needs Chrome (CHROME_PATH)"]
async fn the_user_solves_the_captcha_and_the_handover_returns_solved() {
    let base = base_url().await;
    let bin = find_chrome().expect("no Chrome found; set CHROME_PATH");
    let chrome = Chrome::launch(&bin, true).await.unwrap();
    let dir = std::env::temp_dir().join(format!("bagent-handover-chrome-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let paths = Paths {
        config_dir: dir.join("c"),
        data_dir: dir.join("d"),
        runtime_dir: dir.join("r"),
    };
    std::fs::create_dir_all(&paths.data_dir).unwrap();
    let svc = Arc::new(Service::from_parts(Parts {
        paths: paths.clone(),
        config: Config::default(),
        store: FlowStore::in_memory().await.unwrap(),
        audit: AuditLog::open(&paths.audit_log()).unwrap(),
        vault: Vault::from_toml("").unwrap(),
        confirm: Arc::new(Deny),
    }));
    ok(
        &svc,
        Command::Attach {
            ws_url: Some(chrome.ws_url().to_string()),
            port: None,
            user_data_dir: None,
            extension: false,
            tab: None,
        },
    )
    .await;
    chrome.cover_if_asked().await.unwrap();
    let tab = ok(
        &svc,
        Command::TabOpen {
            url: format!("{base}/captcha/"),
            new: false,
            name: None,
            keep: false,
        },
    )
    .await["tab"]["id"]
        .as_str()
        .unwrap()
        .to_string();
    let snap = ok(
        &svc,
        Command::Snapshot {
            opts: Default::default(),
        },
    )
    .await;
    assert_eq!(snap["captcha"], "Recaptcha", "{snap}");

    let notified = dir.join("notified");
    let stub = dir.join("notify.sh");
    std::fs::write(
        &stub,
        format!(
            "#!/bin/sh\necho \"$1|$2\" > \"$0.tmp\" && mv \"$0.tmp\" {}\n",
            notified.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&stub, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    svc.attention().set_notifier(stub);

    let s2 = svc.clone();
    let waiting =
        tokio::spawn(async move { s2.handover(None, Duration::from_secs(60), "live").await });
    let mut item = None;
    for _ in 0..100 {
        item = svc.attention().open().pop();
        if item.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let item = item.expect("no attention raised");
    assert_eq!((item.kind.as_str(), item.tab_id), ("captcha", None));
    assert!(base.contains(&item.site), "{} vs {base}", item.site);
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert!(
        !waiting.is_finished(),
        "solved while the widget still shows"
    );

    // The user passes the check: the challenge goes and the page shows the application.
    let t = WsTransport::connect(chrome.ws_url()).await.unwrap();
    let a = t
        .send(
            None,
            "Target.attachToTarget",
            json!({"targetId": tab, "flatten": true}),
        )
        .await
        .unwrap();
    let session = a["sessionId"].as_str().unwrap();
    let solve = "document.querySelector('.g-recaptcha').remove(); document.title = 'Apply'; \
                 document.body.innerHTML = '<h1>Application</h1><p>Welcome back.</p>';";
    t.send(
        Some(session),
        "Runtime.evaluate",
        json!({"expression": solve}),
    )
    .await
    .unwrap();

    let solved = tokio::time::timeout(Duration::from_secs(10), waiting)
        .await
        .expect("handover did not notice the solved check")
        .unwrap()
        .unwrap();
    assert!(solved);
    assert!(svc.attention().open().is_empty());
    let said = std::fs::read_to_string(&notified).expect("no system notification");
    assert_eq!(
        said.trim(),
        "Druzhe needs you|Solve the check in Chrome. Druzhe continues by itself."
    );
    let snap = ok(
        &svc,
        Command::Snapshot {
            opts: Default::default(),
        },
    )
    .await;
    assert!(snap.get("captcha").is_none(), "{snap}");
}
