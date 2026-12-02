//! Drives the relay with a fake extension on the other end of an in-memory stream.

use std::sync::Arc;
use std::time::Duration;

use bagent_cdp::CdpTransport;
use bagent_core::Error;
use bagent_relay::{ExtRelay, RelayConfig};
use serde_json::{Value, json};
use tokio::io::{
    AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream, Lines, ReadHalf, WriteHalf,
};
use tokio::task::JoinHandle;

fn relay_with(tweak: impl FnOnce(&mut RelayConfig)) -> Arc<ExtRelay> {
    let mut cfg = RelayConfig {
        command_timeout: Duration::from_secs(2),
        ..RelayConfig::default()
    };
    tweak(&mut cfg);
    Arc::new(ExtRelay::new(cfg))
}

fn relay() -> Arc<ExtRelay> {
    relay_with(|_| {})
}

struct Ext {
    lines: Lines<BufReader<ReadHalf<DuplexStream>>>,
    w: WriteHalf<DuplexStream>,
}

/// Opens a link to `relay` (as `bagent`'s native host would) and returns the extension's end.
fn link(relay: &Arc<ExtRelay>) -> (Ext, JoinHandle<bagent_core::Result<()>>) {
    let (ours, theirs) = tokio::io::duplex(1 << 16);
    let (r, w) = tokio::io::split(theirs);
    let relay = relay.clone();
    let task = tokio::spawn(async move { relay.serve(r, w).await });
    let (r, w) = tokio::io::split(ours);
    let ext = Ext {
        lines: BufReader::new(r).lines(),
        w,
    };
    (ext, task)
}

impl Ext {
    async fn send(&mut self, v: Value) {
        let mut line = v.to_string();
        line.push('\n');
        self.w.write_all(line.as_bytes()).await.unwrap();
    }

    /// Next JSON message, or None once the relay ends the link.
    async fn recv(&mut self) -> Option<Value> {
        let line = tokio::time::timeout(Duration::from_secs(5), self.lines.next_line())
            .await
            .expect("relay sent nothing");
        line.ok()
            .flatten()
            .map(|l| serde_json::from_str(&l).unwrap())
    }

    /// Next message that is not a ping.
    async fn recv_cmd(&mut self) -> Option<Value> {
        loop {
            let v = self.recv().await?;
            if v["type"] != "ping" {
                return Some(v);
            }
        }
    }

    /// Says hello and returns the welcome.
    async fn hello(&mut self) -> Value {
        self.send(json!({"type": "hello", "ext_version": "0.2.0"}))
            .await;
        let w = self.recv().await.unwrap();
        assert_eq!(w["type"], "welcome", "{w}");
        w
    }
}

async fn connected(relay: &Arc<ExtRelay>) -> Ext {
    let (mut ext, _task) = link(relay);
    ext.hello().await;
    ext
}

async fn eventually(what: &str, mut f: impl FnMut() -> bool) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while !f() {
        assert!(tokio::time::Instant::now() < deadline, "{what}");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

#[tokio::test]
async fn connected_only_after_hello_which_gets_a_welcome() {
    let r = relay();
    r.set_welcome("ui", Some("http://127.0.0.1:3100/#token=t".into()));
    let (mut ext, _task) = link(&r);
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert!(
        !r.is_connected(),
        "a link that never said hello is not connected"
    );
    assert!(r.extension_info().is_none());
    let w = ext.hello().await;
    assert_eq!(
        w,
        json!({"type": "welcome", "mode": "ui", "dashboard_url": "http://127.0.0.1:3100/#token=t"})
    );
    assert!(r.is_connected());
    assert_eq!(r.extension_info().unwrap().version, "0.2.0");
}

#[tokio::test]
async fn daemon_welcome_has_no_dashboard_url() {
    let r = relay();
    let mut ext = connected(&r).await;
    // A repeated hello (after a host_status true) is welcomed again.
    assert_eq!(
        ext.hello().await,
        json!({"type": "welcome", "mode": "daemon"})
    );
}

#[tokio::test]
async fn messages_before_hello_are_ignored() {
    let r = relay();
    let (mut ext, _task) = link(&r);
    ext.send(json!({"type": "attached", "tab_id": 3})).await;
    ext.hello().await;
    assert_eq!(r.adopted(), None);
}

#[tokio::test]
async fn send_without_extension_fails() {
    let r = relay();
    let err = r.send(None, "Page.enable", json!({})).await.unwrap_err();
    assert!(matches!(err, Error::Transport(_)), "{err}");
    let err = r.list_tabs().await.unwrap_err();
    assert!(matches!(err, Error::Transport(_)), "{err}");
}

#[tokio::test]
async fn send_round_trips_cdp_by_id() {
    let r = relay();
    let mut ext = connected(&r).await;
    let fake = tokio::spawn(async move {
        let cmd = ext.recv_cmd().await.unwrap();
        assert_eq!(cmd["type"], "cdp");
        assert_eq!(cmd["method"], "Runtime.evaluate");
        assert_eq!(cmd["session_id"], "S1");
        assert_eq!(cmd["params"]["expression"], "1+1");
        ext.send(json!({"type": "cdp_result", "id": cmd["id"], "result": {"value": 2}}))
            .await;
        let cmd = ext.recv_cmd().await.unwrap();
        ext.send(json!({"type": "cdp_result", "id": cmd["id"],
                        "error": {"code": -32000, "message": "nope"}}))
            .await;
        ext
    });
    let v = r
        .send(Some("S1"), "Runtime.evaluate", json!({"expression": "1+1"}))
        .await
        .unwrap();
    assert_eq!(v, json!({"value": 2}));
    let err = r.send(None, "Page.bogus", json!({})).await.unwrap_err();
    assert!(matches!(err, Error::Cdp { code: -32000, .. }), "{err}");
    fake.await.unwrap();
}

#[tokio::test]
async fn send_times_out() {
    let r = relay_with(|c| c.command_timeout = Duration::from_millis(100));
    let _ext = connected(&r).await;
    let err = r.send(None, "Page.enable", json!({})).await.unwrap_err();
    assert!(matches!(err, Error::Timeout(_)), "{err}");
}

#[tokio::test]
async fn events_are_broadcast_with_session_id() {
    let r = relay();
    let mut ext = connected(&r).await;
    let mut rx = r.events();
    ext.send(json!({"type": "cdp_event", "session_id": "S2",
                    "method": "Page.loadEventFired", "params": {"timestamp": 1.5}}))
        .await;
    let ev = tokio::time::timeout(Duration::from_secs(2), rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(ev.session_id.as_deref(), Some("S2"));
    assert_eq!(ev.method, "Page.loadEventFired");
    assert_eq!(ev.params, json!({"timestamp": 1.5}));
}

#[tokio::test]
async fn attach_waits_for_attached() {
    let r = relay();
    let mut ext = connected(&r).await;
    let fake = tokio::spawn(async move {
        let cmd = ext.recv_cmd().await.unwrap();
        assert_eq!(cmd, json!({"type": "attach", "tab_id": 7}));
        // An unrelated tab's notice must not complete the wait.
        ext.send(json!({"type": "attached", "tab_id": 8})).await;
        ext.send(json!({"type": "attached", "tab_id": 7})).await;
        ext
    });
    r.attach(7).await.unwrap();
    assert_eq!(r.adopted(), Some(7));
    fake.await.unwrap();
}

#[tokio::test]
async fn attach_fails_on_detached() {
    let r = relay();
    let mut ext = connected(&r).await;
    let fake = tokio::spawn(async move {
        ext.recv_cmd().await.unwrap();
        ext.send(json!({"type": "detached", "tab_id": 7, "reason": "canceled_by_user"}))
            .await;
        ext
    });
    let err = r.attach(7).await.unwrap_err();
    assert!(err.to_string().contains("canceled_by_user"), "{err}");
    fake.await.unwrap();
}

#[tokio::test]
async fn list_tabs_returns_tabs() {
    let r = relay();
    let mut ext = connected(&r).await;
    let fake = tokio::spawn(async move {
        assert_eq!(ext.recv_cmd().await.unwrap(), json!({"type": "list_tabs"}));
        ext.send(json!({"type": "tabs", "tabs": [
            {"id": 7, "url": "https://x.test/", "title": "X", "active": true}
        ]}))
        .await;
        ext
    });
    let tabs = r.list_tabs().await.unwrap();
    assert_eq!(tabs.len(), 1);
    assert_eq!(tabs[0].id, 7);
    assert!(tabs[0].active);
    fake.await.unwrap();
}

#[tokio::test]
async fn an_error_reply_fails_the_request_at_once() {
    let r = relay_with(|c| c.command_timeout = Duration::from_secs(30));
    let mut ext = connected(&r).await;
    let fake = tokio::spawn(async move {
        for _ in 0..2 {
            ext.recv_cmd().await.unwrap();
            ext.send(json!({"type": "error", "message": "tabs: boom"}))
                .await;
        }
        ext
    });
    let started = std::time::Instant::now();
    let err = r.list_tabs().await.unwrap_err();
    assert!(err.to_string().contains("tabs: boom"), "{err}");
    let err = r.attach(7).await.unwrap_err();
    assert!(err.to_string().contains("tabs: boom"), "{err}");
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "waited for the timeout"
    );
    fake.await.unwrap();
}

#[tokio::test]
async fn an_unsolicited_attached_is_adopted_until_detached() {
    let r = relay();
    let mut ext = connected(&r).await;
    ext.send(json!({"type": "attached", "tab_id": 42})).await;
    eventually("tab not adopted", || r.adopted() == Some(42)).await;
    ext.send(json!({"type": "detached", "tab_id": 5, "reason": "x"}))
        .await;
    ext.send(json!({"type": "detached", "tab_id": 42, "reason": "canceled_by_user"}))
        .await;
    eventually("tab still adopted", || r.adopted().is_none()).await;
}

#[tokio::test]
async fn disconnect_then_relink() {
    let r = relay_with(|c| c.command_timeout = Duration::from_secs(30));
    let (mut ext, task) = link(&r);
    ext.hello().await;
    let pending = tokio::spawn({
        let r = r.clone();
        async move { r.send(None, "Page.enable", json!({})).await }
    });
    assert_eq!(ext.recv_cmd().await.unwrap()["method"], "Page.enable");
    drop(ext);
    let err = pending.await.unwrap().unwrap_err();
    assert!(matches!(err, Error::Transport(_)), "{err}");
    task.await.unwrap().unwrap();
    assert!(!r.is_connected());
    // Kept for status after the extension goes away.
    assert_eq!(r.extension_info().unwrap().version, "0.2.0");

    let mut ext = connected(&r).await;
    let fake = tokio::spawn(async move {
        let cmd = ext.recv_cmd().await.unwrap();
        ext.send(json!({"type": "cdp_result", "id": cmd["id"], "result": {}}))
            .await;
        ext
    });
    r.send(None, "Page.enable", json!({})).await.unwrap();
    fake.await.unwrap();
}

#[tokio::test]
async fn a_new_link_replaces_the_old_and_fails_pending() {
    let r = relay();
    let (mut old, old_task) = link(&r);
    old.hello().await;
    let pending = tokio::spawn({
        let r = r.clone();
        async move { r.send(None, "Page.enable", json!({})).await }
    });
    assert_eq!(old.recv_cmd().await.unwrap()["method"], "Page.enable");

    let mut new = connected(&r).await;
    let err = pending.await.unwrap().unwrap_err();
    assert!(matches!(err, Error::Transport(_)), "{err}");
    // The relay ends the old link.
    old_task.await.unwrap().unwrap();
    assert!(r.is_connected());

    let fake = tokio::spawn(async move {
        let cmd = new.recv_cmd().await.unwrap();
        new.send(json!({"type": "cdp_result", "id": cmd["id"], "result": {}}))
            .await;
        new
    });
    r.send(None, "Page.enable", json!({})).await.unwrap();
    fake.await.unwrap();
}

#[tokio::test]
async fn pings_periodically_once_connected() {
    let r = relay_with(|c| c.ping_interval = Duration::from_millis(50));
    let mut ext = connected(&r).await;
    assert_eq!(ext.recv().await.unwrap()["type"], "ping");
    ext.send(json!({"type": "pong"})).await;
    assert_eq!(ext.recv().await.unwrap()["type"], "ping");
    assert!(r.is_connected());
}

#[tokio::test]
async fn garbage_lines_are_skipped() {
    let r = relay();
    let (mut ext, _task) = link(&r);
    ext.w.write_all(b"not json\n\n").await.unwrap();
    ext.hello().await;
    assert!(r.is_connected());
}
