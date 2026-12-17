//! Needs a real Chrome: `CHROME_PATH=... cargo test -p bagent-page -- --ignored`.
//! `record_fixtures` rewrites `tests/fixtures/*.capture.json` only with `UPDATE_FIXTURES=1`;
//! review the golden diff after.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use bagent_cdp::{CdpTransport, Chrome, WsTransport, find_chrome, wait_for_event};
use bagent_core::{Ref, SnapshotOpts};
use bagent_page::{Page, capture};
use serde_json::json;

const WAIT: Duration = Duration::from_secs(15);
const FIXTURES: &[&str] = &["form", "iframe", "clickable"];

fn fixtures_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures")
}

/// Launches Chrome and returns it with a transport and an attached page session.
async fn open() -> (Chrome, Arc<dyn CdpTransport>, String) {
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
    let attached = wait_for_event(&mut events, WAIT, |e| {
        e.method == "Target.attachedToTarget" && e.params["targetInfo"]["type"] == "page"
    })
    .await
    .unwrap();
    let session = attached.params["sessionId"].as_str().unwrap().to_string();
    t.send(Some(&session), "Page.enable", json!({}))
        .await
        .unwrap();
    chrome.cover_if_asked().await.unwrap();
    (chrome, t, session)
}

async fn goto(t: &Arc<dyn CdpTransport>, session: &str, name: &str) {
    let mut events = t.events();
    let url = format!("file://{}/{name}.html", fixtures_dir().display());
    t.send(Some(session), "Page.navigate", json!({"url": url}))
        .await
        .unwrap();
    wait_for_event(&mut events, WAIT, |e| {
        e.method == "Page.loadEventFired" && e.session_id.as_deref() == Some(session)
    })
    .await
    .unwrap();
}

#[tokio::test]
#[ignore = "launches Chrome; set CHROME_PATH or install Chrome for Testing"]
async fn record_fixtures() {
    if std::env::var("UPDATE_FIXTURES").as_deref() != Ok("1") {
        eprintln!("skipped: set UPDATE_FIXTURES=1 to rewrite tests/fixtures/*.capture.json");
        return;
    }
    let (_chrome, t, session) = open().await;
    for name in FIXTURES {
        goto(&t, &session, name).await;
        let mut cap = capture(t.as_ref(), Some(&session), &Default::default(), None)
            .await
            .unwrap();
        // Machine-independent URL so fixtures don't churn between checkouts.
        cap.url = format!("file:///fixtures/{name}.html");
        let path = fixtures_dir().join(format!("{name}.capture.json"));
        std::fs::write(&path, serde_json::to_string_pretty(&cap).unwrap() + "\n").unwrap();
    }
}

#[tokio::test]
#[ignore = "launches Chrome; set CHROME_PATH or install Chrome for Testing"]
async fn live_snapshot_resolve_and_read() {
    let (_chrome, t, session) = open().await;
    goto(&t, &session, "form").await;
    let mut page = Page::new(t.clone(), Some(session.clone()));
    let opts = SnapshotOpts {
        interactive: true,
        ..Default::default()
    };
    let s1 = page.snapshot(&opts).await.unwrap();
    let submit = s1
        .refs
        .iter()
        .find(|r| r.name == "Submit application")
        .unwrap()
        .r#ref;

    // Same document: refs are durable and resolve to a live node.
    let s2 = page.snapshot(&opts).await.unwrap();
    assert_eq!(s1.text, s2.text);
    page.resolve(submit).await.unwrap();

    // Scope and text read.
    let scoped = page
        .snapshot(&SnapshotOpts {
            scope: Some("form".into()),
            ..Default::default()
        })
        .await
        .unwrap();
    assert!(!scoped.text.contains("heading"), "{}", scoped.text);
    let text = page.read_text(Some("h1"), 3).await.unwrap();
    assert_eq!(text, "Job\n[truncated: 12 more chars]");

    // Navigation makes the old ref stale and the next snapshot never reuses its id.
    goto(&t, &session, "form").await;
    let err = page.resolve(submit).await.unwrap_err().to_string();
    assert!(err.contains("stale"), "{err}");
    let s3 = page.snapshot(&opts).await.unwrap();
    assert!(s3.refs.iter().all(|r| r.r#ref > submit));
    assert!(page.resolve(Ref(submit.0)).await.is_err());
}
