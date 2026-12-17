//! Learned approvals against a real Chrome on the editor fixture: "Publish" only opens a
//! preview, so it is asked about once; "Publish now" sends a POST, so it is asked every time
//! with what it sent, until the user chooses "always allow on this site".
//! Run: `CHROME_PATH=... cargo test -p bagent --test learned_chrome -- --ignored`.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use bagent::api::{Command, Request};
use bagent::config::{Config, Paths};
use bagent::service::{Parts, Service};
use bagent_cdp::{Chrome, find_chrome};
use bagent_core::relay::Remember;
use bagent_core::{Action, Confirm, ConfirmRequest, Decision, Locator};
use bagent_flow::FlowStore;
use bagent_guard::{AuditLog, Vault};
use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

fn sites() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/sites")
}

/// `FIXTURE_BASE_URL` (set by scripts/e2e.sh), else serves `fixtures/sites` on 127.0.0.1
/// (anything that is not a file, like the editor's `POST publish`, is a 404).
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
                let (status, body) = match std::fs::read(sites().join(&file)) {
                    Ok(b) if !file.contains("..") => ("200 OK", b),
                    _ => ("404 Not Found", b"not found".to_vec()),
                };
                let head = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\n\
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

/// Approves and records every question; says "always allow" with the answer when told to.
#[derive(Default)]
struct User {
    asked: Mutex<Vec<ConfirmRequest>>,
    always_allow: Mutex<bool>,
}

#[async_trait]
impl Confirm for User {
    async fn confirm(&self, req: &ConfirmRequest) -> bagent_core::Result<Decision> {
        self.asked.lock().unwrap().push(req.clone());
        if *self.always_allow.lock().unwrap() {
            bagent_guard::remember_answer(Remember::Allow);
        }
        Ok(Decision::Approve)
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

async fn act(svc: &Service, step: Action) -> Value {
    ok(
        svc,
        Command::Act {
            step,
            allow: vec![],
            generation: None,
        },
    )
    .await
}

fn click(css: &str) -> Action {
    Action::Click {
        target: Locator::css(css).into(),
    }
}

/// Opens the editor, writes a story and opens the preview with "Publish".
async fn draft(svc: &Service, base: &str) {
    act(
        svc,
        Action::Navigate {
            url: format!("{base}/editor/"),
        },
    )
    .await;
    act(
        svc,
        Action::Fill {
            target: Locator::css("#title").into(),
            value: "Learned".into(),
        },
    )
    .await;
    act(
        svc,
        Action::Type {
            target: Locator::css("#body").into(),
            text: "A story".into(),
        },
    )
    .await;
    act(svc, click("#publish")).await;
}

#[tokio::test]
#[ignore = "needs Chrome (CHROME_PATH)"]
async fn the_preview_runs_unasked_and_publish_now_asks_until_always_allowed() {
    let base = base_url().await;
    let bin = find_chrome().expect("no Chrome found; set CHROME_PATH");
    let chrome = Chrome::launch(&bin, true).await.unwrap();
    let dir = std::env::temp_dir().join(format!("bagent-learned-chrome-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let paths = Paths {
        config_dir: dir.join("c"),
        data_dir: dir.join("d"),
        runtime_dir: dir.join("r"),
    };
    std::fs::create_dir_all(&paths.data_dir).unwrap();
    let user = Arc::new(User::default());
    let svc = Service::from_parts(Parts {
        paths: paths.clone(),
        config: Config::default(),
        store: FlowStore::in_memory().await.unwrap(),
        audit: AuditLog::open(&paths.audit_log()).unwrap(),
        vault: Vault::from_toml("").unwrap(),
        confirm: user.clone(),
    });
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
    let asked = || {
        user.asked
            .lock()
            .unwrap()
            .iter()
            .map(|r| (r.summary.clone(), r.learned.clone().unwrap_or_default()))
            .collect::<Vec<_>>()
    };

    // First publish: both buttons are new. The preview runs at once and sends nothing, so
    // only "Publish now" is asked about, when it sends the story (ADR 0014).
    draft(&svc, &base).await;
    let out = act(&svc, click("#publish-now")).await;
    assert_eq!(
        out["effects"]["mutations"][0], "POST /editor/publish",
        "{out}"
    );
    let first = "first time: Druzhe will learn what this does".to_string();
    assert_eq!(
        asked(),
        vec![("click button \"Publish now\"".into(), first)]
    );

    // Second publish: the preview is known to only change the page; "Publish now" asks with
    // what it sent. The user now chooses "always allow on this site".
    *user.always_allow.lock().unwrap() = true;
    draft(&svc, &base).await;
    act(&svc, click("#publish-now")).await;
    let a = asked();
    assert_eq!(a.len(), 2, "{a:?}");
    assert_eq!(
        a[1],
        (
            "click button \"Publish now\"".into(),
            "last time it sent POST /editor/publish".into()
        )
    );
    let reason = user.asked.lock().unwrap()[1].reason.clone();
    assert_eq!(reason, "last time this sent POST /editor/publish");

    // Third publish: nothing is asked.
    draft(&svc, &base).await;
    act(&svc, click("#publish-now")).await;
    assert_eq!(asked().len(), 2);
    let learned = ok(&svc, Command::LearnedList).await;
    let list = learned["learned"].as_array().unwrap();
    assert_eq!(list.len(), 2, "{learned}");
    let now = list.iter().find(|l| l["name"] == "publish now").unwrap();
    assert_eq!(now["kind"], "commits");
    assert_eq!(now["user"], "allow");
    assert_eq!(now["seen"], 3);

    drop(chrome);
    let _ = std::fs::remove_dir_all(&dir);
}
