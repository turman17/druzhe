//! Needs a real Chrome: `CHROME_PATH=... cargo test -p bagent-cdp -- --ignored`.

use std::sync::Arc;
use std::time::Duration;

use bagent_cdp::{CdpTransport, Chrome, WsTransport, find_chrome, wait_for_event};
use serde_json::json;

const WAIT: Duration = Duration::from_secs(15);

#[tokio::test]
#[ignore = "launches Chrome; set CHROME_PATH or install Chrome for Testing"]
async fn auto_attach_navigate_and_read_title() {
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
    assert_eq!(attached.session_id, None);

    t.send(Some(&session), "Page.enable", json!({}))
        .await
        .unwrap();
    let url = "data:text/html,<title>bagent ok</title><p>hi</p>";
    t.send(Some(&session), "Page.navigate", json!({"url": url}))
        .await
        .unwrap();
    wait_for_event(&mut events, WAIT, |e| {
        e.method == "Page.loadEventFired" && e.session_id.as_deref() == Some(&session)
    })
    .await
    .unwrap();

    let r = t
        .send(
            Some(&session),
            "Runtime.evaluate",
            json!({"expression": "document.title", "returnByValue": true}),
        )
        .await
        .unwrap();
    assert_eq!(r["result"]["value"], "bagent ok");
}
