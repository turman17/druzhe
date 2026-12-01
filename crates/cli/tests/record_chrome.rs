//! Screencast and GIF recording against a real Chrome on the mock ATS form (`fixtures/sites/ats`).
//! Run: `CHROME_PATH=... cargo test -p bagent --test record_chrome -- --ignored`.

use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use bagent::record::{Live, PageTarget, RECORD_MAX_WIDTH, Source};
use bagent_cdp::{CdpTransport, Chrome, WsTransport, find_chrome, wait_for_event};
use bagent_core::{Action, Browser, Locator, Target};
use bagent_page::CdpBrowser;
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

const WAIT: Duration = Duration::from_secs(15);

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

struct Tab(PageTarget);

#[async_trait]
impl Source for Tab {
    async fn target(&self) -> Option<PageTarget> {
        Some(self.0.clone())
    }
}

fn css(s: &str) -> Target {
    Locator::css(s).into()
}

#[tokio::test]
#[ignore = "needs Chrome (CHROME_PATH)"]
async fn recording_the_ats_form_while_filling_makes_a_gif() {
    let base = base_url().await;
    let bin = find_chrome().expect("no Chrome found; set CHROME_PATH");
    let _chrome = Chrome::launch(&bin, true).await.unwrap();
    let t: Arc<dyn CdpTransport> = Arc::new(WsTransport::connect(_chrome.ws_url()).await.unwrap());
    let mut events = t.events();
    t.send(
        None,
        "Target.setAutoAttach",
        json!({"autoAttach": true, "waitForDebuggerOnStart": false, "flatten": true}),
    )
    .await
    .unwrap();
    let attached = wait_for_event(&mut events, WAIT, |e| {
        e.method == "Target.attachedToTarget" && e.params["targetInfo"]["type"] == "page"
    })
    .await
    .unwrap();
    let session = attached.params["sessionId"].as_str().unwrap().to_string();
    let b = CdpBrowser::attach(t.clone(), Some(&session)).await.unwrap();
    b.set_overlay(true).await.unwrap();

    let dir = std::env::temp_dir().join(format!("bagent-rec-chrome-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let live = Live::new(Arc::new(Tab((t.clone(), Some(session)))), dir.clone());
    let mut viewer = live.subscribe();
    let rec = live.record("ats").unwrap();

    b.act(&Action::Navigate {
        url: format!("{base}/ats/"),
    })
    .await
    .unwrap();
    for (sel, value) in [
        ("#first_name", "Ada"),
        ("#last_name", "Lovelace"),
        ("#email", "ada@example.com"),
        ("#phone", "+44 20 7946 0000"),
    ] {
        b.act(&Action::Fill {
            target: css(sel),
            value: value.into(),
        })
        .await
        .unwrap();
        tokio::time::sleep(Duration::from_millis(300)).await;
    }

    // The live view got frames, scaled by Chrome to at most 1280 wide.
    let f = tokio::time::timeout(WAIT, async {
        loop {
            match viewer.frames.recv().await {
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                r => return r.unwrap(),
            }
        }
    })
    .await
    .unwrap();
    assert!(f.width > 0 && f.jpeg_b64.starts_with("/9j/"), "{f:?}");
    drop(viewer);

    let path = rec.stop().await.unwrap();
    assert_eq!(path, dir.join("ats.gif"));
    let mut opts = gif::DecodeOptions::new();
    opts.set_color_output(gif::ColorOutput::Indexed);
    let mut d = opts.read_info(File::open(&path).unwrap()).unwrap();
    assert!(
        u32::from(d.width()) <= RECORD_MAX_WIDTH,
        "width {}",
        d.width()
    );
    let mut frames = 0;
    while d.read_next_frame().unwrap().is_some() {
        frames += 1;
    }
    assert!(frames > 1, "only {frames} frame(s)");
    eprintln!(
        "{} frames, {} bytes",
        frames,
        std::fs::metadata(&path).unwrap().len()
    );
}
