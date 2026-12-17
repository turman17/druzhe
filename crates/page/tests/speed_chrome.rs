//! Speed on real-site shapes against a real Chrome: settling after a click into a prerendered
//! page, and `wait idle` on a page whose network never goes quiet.
//! Run: `CHROME_PATH=... [FIXTURE_BASE_URL=...] cargo test -p bagent-page --test speed_chrome -- --ignored`.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use bagent_cdp::{CdpTransport, Chrome, WsTransport, find_chrome, wait_for_event};
use bagent_core::{Action, Browser, Locator, WaitCond};
use bagent_page::CdpBrowser;
use serde_json::json;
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
                    Some("txt") => "text/plain",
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

struct Env {
    _chrome: Chrome,
    t: Arc<dyn CdpTransport>,
    session: String,
    b: CdpBrowser,
    base: String,
}

async fn open() -> Env {
    let base = base_url().await;
    let bin = find_chrome().expect("no Chrome found; set CHROME_PATH");
    let chrome = Chrome::launch(&bin, true).await.unwrap();
    let t: Arc<dyn CdpTransport> = Arc::new(WsTransport::connect(chrome.ws_url()).await.unwrap());
    let mut events = t.events();
    t.send(
        None,
        "Target.setAutoAttach",
        json!({"autoAttach": true, "waitForDebuggerOnStart": false, "flatten": true}),
    )
    .await
    .unwrap();
    let attached = wait_for_event(&mut events, Duration::from_secs(15), |e| {
        e.method == "Target.attachedToTarget" && e.params["targetInfo"]["type"] == "page"
    })
    .await
    .unwrap();
    let session = attached.params["sessionId"].as_str().unwrap().to_string();
    let b = CdpBrowser::attach(t.clone(), Some(&session)).await.unwrap();
    chrome.cover_if_asked().await.unwrap();
    Env {
        _chrome: chrome,
        t,
        session,
        b,
        base,
    }
}

impl Env {
    async fn go(&self, page: &str) {
        let url = format!("{}/{page}", self.base);
        self.b.act(&Action::Navigate { url }).await.unwrap();
    }

    async fn eval(&self, expr: &str) -> serde_json::Value {
        let r = self
            .t
            .send(
                Some(&self.session),
                "Runtime.evaluate",
                json!({"expression": expr, "returnByValue": true}),
            )
            .await
            .unwrap();
        r["result"]["value"].clone()
    }
}

#[tokio::test]
#[ignore = "needs Chrome"]
async fn a_click_into_a_prerendered_page_settles_at_once() {
    let env = open().await;
    env.go("prerender/").await;
    // Give the speculation rules time to prerender the article.
    tokio::time::sleep(Duration::from_secs(2)).await;
    let t = Instant::now();
    let out = env
        .b
        .act(&Action::Click {
            target: Locator::css("#post").into(),
        })
        .await
        .unwrap();
    let took = t.elapsed();
    assert!(took < Duration::from_secs(2), "{took:?}");
    assert!(out.url.ends_with("/prerender/article.html"), "{}", out.url);
    assert_eq!(out.note, None);
    // Chrome refuses to prerender while DevTools is attached (`PrerenderingDisabledByDevTools`,
    // even after `Page.setPrerenderingAllowed`), so this load is an ordinary one; the unit test
    // `settle_ends_when_an_activated_document_is_already_loaded` covers an activation.
    let activated = env
        .eval("performance.getEntriesByType('navigation')[0].activationStart > 0")
        .await;
    if activated == json!(true) {
        eprintln!("prerender activation seen");
    }
}

#[tokio::test]
#[ignore = "needs Chrome"]
async fn wait_idle_on_a_never_quiet_page_continues_within_the_cap() {
    let env = open().await;
    env.go("busy/").await;
    let t = Instant::now();
    let out = env
        .b
        .act(&Action::Wait {
            cond: WaitCond::Idle,
        })
        .await
        .unwrap();
    let took = t.elapsed();
    assert!(took <= Duration::from_millis(3500), "{took:?}");
    assert!(out.note.unwrap().contains("network still busy"));
}

#[tokio::test]
#[ignore = "needs Chrome"]
async fn a_long_ms_wait_ends_once_the_page_is_idle() {
    let env = open().await;
    env.go("ats/").await;
    let t = Instant::now();
    env.b
        .act(&Action::Wait {
            cond: WaitCond::Ms(6000),
        })
        .await
        .unwrap();
    let took = t.elapsed();
    assert!(took < Duration::from_millis(2000), "{took:?}");
}

#[tokio::test]
#[ignore = "needs Chrome"]
async fn a_long_ms_wait_on_a_busy_page_never_runs_longer_than_asked() {
    let env = open().await;
    env.go("busy/").await;
    let t = Instant::now();
    env.b
        .act(&Action::Wait {
            cond: WaitCond::Ms(2000),
        })
        .await
        .unwrap();
    let took = t.elapsed();
    assert!(
        took >= Duration::from_millis(1900) && took < Duration::from_millis(2600),
        "{took:?}"
    );
}
