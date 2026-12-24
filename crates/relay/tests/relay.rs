//! Drives the relay with a fake extension on the other end of an in-memory stream.

use std::sync::Arc;
use std::time::Duration;

use bagent_cdp::CdpTransport;
use bagent_core::Error;
use bagent_core::relay::{AgentStatus, RelayMsg};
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

    /// Next JSON message with no deadline, or None once the relay ends the link.
    async fn recv_slow(&mut self) -> Option<Value> {
        let line = self.lines.next_line().await.ok().flatten()?;
        Some(serde_json::from_str(&line).unwrap())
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
    assert!(!r.extension_info().unwrap().unpacked);
}

#[tokio::test]
async fn an_unpacked_extension_says_so_and_gets_the_update_on_link() {
    let r = relay();
    r.set_update(RelayMsg::Update {
        current: "0.1.0".into(),
        latest: Some("0.1.2".into()),
        url: None,
        progress: None,
        error: None,
    });
    let (mut ext, _task) = link(&r);
    ext.send(json!({"type": "hello", "ext_version": "0.0.9", "unpacked": true}))
        .await;
    assert_eq!(ext.recv_cmd().await.unwrap()["type"], "welcome");
    assert_eq!(
        ext.recv_cmd().await.unwrap(),
        json!({"type": "update", "current": "0.1.0", "latest": "0.1.2"})
    );
    assert!(r.extension_info().unwrap().unpacked);
    let mut controls = r.controls();
    ext.send(json!({"type": "update_run"})).await;
    assert_eq!(controls.recv().await.unwrap(), RelayMsg::UpdateRun);
}

#[tokio::test]
async fn a_flood_of_events_while_pings_are_unread_does_not_deadlock() {
    // A busy page (network events) filled both directions of a small pipe: the relay blocked
    // writing a ping while the extension blocked writing events, and nothing moved again.
    let relay = relay_with(|c| c.ping_interval = Duration::from_millis(1));
    let (ours, theirs) = tokio::io::duplex(1024);
    let (r, w) = tokio::io::split(theirs);
    let rl = relay.clone();
    tokio::spawn(async move { rl.serve(r, w).await });
    let (r, mut w) = tokio::io::split(ours);
    w.write_all(b"{\"type\":\"hello\",\"ext_version\":\"0.2.0\"}\n")
        .await
        .unwrap();
    // Flood without reading anything the relay sends (welcome, pings).
    let event = json!({"type": "cdp_event", "tab_id": 1, "method": "Network.requestWillBeSent",
                       "params": {"pad": "x".repeat(200)}})
    .to_string()
        + "\n";
    let flood = async {
        for i in 0..2000 {
            w.write_all(event.as_bytes()).await.unwrap();
            if i % 50 == 0 {
                // Spread over time, so unread pings pile up as on a real busy page.
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(5), flood)
        .await
        .expect("the relay stopped reading while its writes were blocked");
    drop(r);
}

#[tokio::test]
async fn wait_connected_sees_a_late_link() {
    // A new socket owner (mcp taking over from the dashboard) is asked to act before the
    // native host relinks; waiting briefly beats failing at once.
    let relay = relay();
    assert!(!relay.wait_connected(Duration::from_millis(50)).await);
    let r = relay.clone();
    let late = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(200)).await;
        connected(&r).await
    });
    assert!(relay.wait_connected(Duration::from_secs(3)).await);
    drop(late.await.unwrap());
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
async fn status_ask_is_answered_with_the_status() {
    let r = relay();
    r.on_status_ask(|| RelayMsg::Status {
        version: "0.3.0".into(),
        agents: vec![AgentStatus {
            name: "Claude Code".into(),
            present: true,
            mcp: Some(true),
            skill: Some(true),
        }],
    });
    let mut ext = connected(&r).await;
    ext.send(json!({"type": "status_ask"})).await;
    assert_eq!(
        ext.recv_cmd().await.unwrap(),
        json!({"type": "status", "version": "0.3.0", "agents": [
            {"name": "Claude Code", "present": true, "mcp": true, "skill": true},
        ]})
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
    assert_eq!(r.attached_tabs(), [8, 7]);
    // Ours is not a tab the user attached; the unsolicited one is.
    assert_eq!(r.adopted(), Some(8));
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

#[tokio::test]
async fn a_tab_view_tags_commands_and_gets_only_its_events() {
    let r = relay();
    let mut ext = connected(&r).await;
    let (a, b) = (r.tab(7), r.tab(8));
    let (mut ra, mut rb) = (a.events(), b.events());
    let fake = tokio::spawn(async move {
        let cmd = ext.recv_cmd().await.unwrap();
        assert_eq!(cmd["tab_id"], 8, "{cmd}");
        assert_eq!(cmd["method"], "Page.enable");
        ext.send(json!({"type": "cdp_result", "id": cmd["id"], "result": {"ok": 8}}))
            .await;
        ext.send(json!({"type": "cdp_event", "tab_id": 7, "method": "A", "params": {}}))
            .await;
        ext.send(json!({"type": "cdp_event", "tab_id": 8, "method": "B", "params": {}}))
            .await;
        ext
    });
    assert_eq!(
        b.send(None, "Page.enable", json!({})).await.unwrap(),
        json!({"ok": 8})
    );
    let ea = tokio::time::timeout(Duration::from_secs(2), ra.recv())
        .await
        .unwrap()
        .unwrap();
    let eb = tokio::time::timeout(Duration::from_secs(2), rb.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!((ea.method.as_str(), eb.method.as_str()), ("A", "B"));
    assert!(ra.try_recv().is_err() && rb.try_recv().is_err());
    fake.await.unwrap();
}

#[tokio::test]
async fn an_event_without_a_tab_goes_to_the_tab_attached_last() {
    let r = relay();
    let mut ext = connected(&r).await;
    let mut r5 = r.tab(5).events();
    let mut r6 = r.tab(6).events();
    ext.send(json!({"type": "attached", "tab_id": 5})).await;
    ext.send(json!({"type": "attached", "tab_id": 6})).await;
    ext.send(json!({"type": "cdp_event", "method": "X", "params": {}}))
        .await;
    let ev = tokio::time::timeout(Duration::from_secs(2), r6.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(ev.method, "X");
    assert!(r5.try_recv().is_err());
}

#[tokio::test]
async fn open_tab_returns_an_agent_tab() {
    let r = relay();
    let mut ext = connected(&r).await;
    let fake = tokio::spawn(async move {
        let cmd = ext.recv_cmd().await.unwrap();
        assert_eq!(
            cmd,
            json!({"type": "open_tab", "url": "https://x.test/", "active": true})
        );
        ext.send(json!({"type": "opened", "tab_id": 11})).await;
        ext
    });
    assert_eq!(r.open_tab("https://x.test/", true).await.unwrap(), 11);
    assert!(r.agent_tabs().contains(&11));
    assert!(r.user_tabs().is_empty());
    assert_eq!(r.attached_tabs(), [11]);
    // The agent's own tab is not one the user adopted.
    assert_eq!(r.adopted(), None);
    fake.await.unwrap();
}

#[tokio::test]
async fn close_tab_waits_for_detached_and_forgets_it() {
    let r = relay();
    let mut ext = connected(&r).await;
    ext.send(json!({"type": "opened", "tab_id": 11})).await;
    eventually("not opened", || r.agent_tabs().contains(&11)).await;
    let fake = tokio::spawn(async move {
        let cmd = ext.recv_cmd().await.unwrap();
        assert_eq!(cmd, json!({"type": "close_tab", "tab_id": 11}));
        ext.send(json!({"type": "detached", "tab_id": 11, "reason": "closed"}))
            .await;
        // A user tab is refused.
        ext.recv_cmd().await.unwrap();
        ext.send(json!({"type": "error",
                        "message": "only tabs Druzhe opened can be closed"}))
            .await;
        ext
    });
    r.close_tab(11).await.unwrap();
    assert!(r.agent_tabs().is_empty() && r.attached_tabs().is_empty());
    let err = r.close_tab(3).await.unwrap_err();
    assert!(err.to_string().contains("only tabs Druzhe opened"), "{err}");
    fake.await.unwrap();
}

#[tokio::test]
async fn reload_asks_the_extension_to_reload_itself() {
    let r = relay();
    let mut ext = connected(&r).await;
    r.reload().unwrap();
    assert_eq!(ext.recv_cmd().await.unwrap(), json!({"type": "reload"}));
}

#[tokio::test]
async fn activate_and_detach_are_sent_by_tab() {
    let r = relay();
    let mut ext = connected(&r).await;
    ext.send(json!({"type": "attached", "tab_id": 4})).await;
    eventually("not attached", || r.attached_tabs() == [4]).await;
    r.activate_tab(4).unwrap();
    assert_eq!(
        ext.recv_cmd().await.unwrap(),
        json!({"type": "activate_tab", "tab_id": 4})
    );
    r.detach(4).unwrap();
    assert_eq!(
        ext.recv_cmd().await.unwrap(),
        json!({"type": "detach", "tab_id": 4})
    );
    assert!(r.attached_tabs().is_empty());
}

#[tokio::test]
async fn the_daemon_owns_any_tab_and_pushes_it() {
    let r = relay();
    let mut controls = r.controls();
    let mut ext = connected(&r).await;
    assert!(!r.any_tab());
    // The extension's switch is a request: the daemon decides.
    ext.send(json!({"type": "policy", "any_tab": true})).await;
    assert_eq!(
        controls.recv().await.unwrap(),
        RelayMsg::Policy { any_tab: true }
    );
    assert!(!r.any_tab());
    r.set_settings("off", true);
    assert!(r.any_tab());
    assert_eq!(
        ext.recv_cmd().await.unwrap(),
        json!({"type": "settings", "approvals_mode": "off", "any_tab": true})
    );
    // A new link gets them right after its welcome.
    drop(ext);
    let mut ext = connected(&r).await;
    assert_eq!(
        ext.recv_cmd().await.unwrap(),
        json!({"type": "settings", "approvals_mode": "off", "any_tab": true})
    );
}

#[tokio::test]
async fn dashboard_open_goes_to_the_daemon_and_the_url_comes_back() {
    let r = relay();
    let mut controls = r.controls();
    let mut ext = connected(&r).await;
    ext.send(json!({"type": "dashboard_open"})).await;
    assert_eq!(controls.recv().await.unwrap(), RelayMsg::DashboardOpen);
    r.dashboard(Ok("http://127.0.0.1:4100/#token=t".into()));
    assert_eq!(
        ext.recv_cmd().await.unwrap(),
        json!({"type": "dashboard", "url": "http://127.0.0.1:4100/#token=t"})
    );
    r.dashboard(Err("bind: denied".into()));
    assert_eq!(
        ext.recv_cmd().await.unwrap(),
        json!({"type": "dashboard", "error": "bind: denied"})
    );
}

#[tokio::test]
async fn release_detaches_and_drops_the_grant() {
    let r = relay();
    let mut ext = connected(&r).await;
    ext.send(json!({"type": "attached", "tab_id": 4})).await;
    eventually("not attached", || r.attached_tabs() == [4]).await;
    r.release(4).unwrap();
    assert_eq!(
        ext.recv_cmd().await.unwrap(),
        json!({"type": "detach", "tab_id": 4, "release": true})
    );
    assert!(r.attached_tabs().is_empty());
}

#[tokio::test]
async fn only_unrequested_attaches_are_user_tabs() {
    let r = relay();
    let mut ext = connected(&r).await;
    ext.send(json!({"type": "attached", "tab_id": 1})).await;
    let fake = tokio::spawn(async move {
        ext.recv_cmd().await.unwrap();
        ext.send(json!({"type": "attached", "tab_id": 2})).await;
        ext
    });
    r.attach(2).await.unwrap();
    assert_eq!(r.user_tabs(), [1].into());
    assert_eq!(r.attached_tabs(), [1, 2]);
    assert_eq!(r.adopted(), Some(1));
    let ext = fake.await.unwrap();
    // The link going away detaches everything.
    drop(ext);
    eventually("tabs kept after disconnect", || {
        r.attached_tabs().is_empty()
    })
    .await;
}

fn ask(id: u64) -> bagent_core::relay::RelayMsg {
    bagent_core::relay::RelayMsg::ConfirmAsk {
        id,
        summary: "click \"Publish now\"".into(),
        origin: "https://x.test".into(),
        reason: "publishes".into(),
        keys: vec!["{{profile.email}}".into()],
        expires_at: 1_796_000_000_000,
        sending: None,
    }
}

#[tokio::test]
async fn confirm_ask_answer_and_cancel() {
    let relay = relay();
    let mut answers = relay.confirm_answers();
    let mut ext = connected(&relay).await;
    relay.confirm_ask(ask(3));
    let m = ext.recv_cmd().await.unwrap();
    assert_eq!(m["type"], "confirm_ask", "{m}");
    assert_eq!(m["id"], 3);
    assert_eq!(m["keys"], json!(["{{profile.email}}"]));

    ext.send(json!({"type": "confirm_answer", "id": 3, "approve": true, "remember": "allow"}))
        .await;
    let a = tokio::time::timeout(Duration::from_secs(5), answers.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(a, (3, true, Some(bagent_core::relay::Remember::Allow)));

    relay.confirm_cancel(3);
    assert_eq!(
        ext.recv_cmd().await.unwrap(),
        json!({"type": "confirm_cancel", "id": 3})
    );
}

#[tokio::test]
async fn an_answer_to_an_unknown_ask_is_ignored() {
    let relay = relay();
    let mut answers = relay.confirm_answers();
    let mut ext = connected(&relay).await;
    relay.confirm_ask(ask(4));
    ext.recv_cmd().await.unwrap();
    relay.confirm_cancel(4);
    ext.recv_cmd().await.unwrap();
    // Finished and never-asked ids both reach nobody.
    ext.send(json!({"type": "confirm_answer", "id": 4, "approve": true}))
        .await;
    ext.send(json!({"type": "confirm_answer", "id": 99, "approve": true}))
        .await;
    relay.confirm_ask(ask(5));
    ext.recv_cmd().await.unwrap();
    ext.send(json!({"type": "confirm_answer", "id": 5, "approve": false}))
        .await;
    let a = tokio::time::timeout(Duration::from_secs(5), answers.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(a, (5, false, None));
}

#[tokio::test]
async fn open_asks_are_sent_again_to_a_new_link() {
    // The popup's service worker sleeps and relinks; a question asked meanwhile must reach it.
    let relay = relay();
    relay.confirm_ask(ask(6));
    relay.confirm_ask(ask(7));
    relay.confirm_cancel(6);
    let mut ext = connected(&relay).await;
    let m = ext.recv_cmd().await.unwrap();
    assert_eq!(
        (m["type"].as_str(), m["id"].as_u64()),
        (Some("confirm_ask"), Some(7))
    );
}

#[test]
fn default_timeouts_fail_fast() {
    let c = RelayConfig::default();
    assert_eq!(c.ping_interval, Duration::from_secs(5));
    assert_eq!(c.dead_after, Duration::from_secs(15));
    assert_eq!(c.request_timeout, Duration::from_secs(10));
    assert_eq!(c.command_timeout, Duration::from_secs(15));
}

#[tokio::test]
async fn a_silent_extension_is_dropped_and_pending_fail_at_once() {
    let r = relay_with(|c| {
        c.command_timeout = Duration::from_secs(30);
        c.ping_interval = Duration::from_millis(50);
        c.dead_after = Duration::from_millis(300);
    });
    let (mut ext, task) = link(&r);
    ext.hello().await;
    let started = tokio::time::Instant::now();
    let pending = tokio::spawn({
        let r = r.clone();
        async move { r.send(None, "Page.enable", json!({})).await }
    });
    let tabs = tokio::spawn({
        let r = r.clone();
        async move { r.list_tabs().await }
    });
    // The extension reads (so writes never block) but never answers anything.
    let reader = tokio::spawn(async move { while ext.recv().await.is_some() {} });
    for err in [
        pending.await.unwrap().unwrap_err(),
        tabs.await.unwrap().unwrap_err(),
    ] {
        assert!(matches!(err, Error::Transport(_)), "{err}");
        assert!(err.to_string().contains("stopped responding"), "{err}");
    }
    assert!(started.elapsed() < Duration::from_secs(2));
    // The link ends, so the native host sees the stream close and relinks.
    assert!(task.await.unwrap().is_err());
    reader.await.unwrap();
    assert!(!r.is_connected());
    let t = tokio::time::Instant::now();
    assert!(r.send(None, "Page.enable", json!({})).await.is_err());
    assert!(t.elapsed() < Duration::from_secs(1));
}

#[tokio::test]
async fn pongs_keep_the_link_alive() {
    let r = relay_with(|c| {
        c.ping_interval = Duration::from_millis(50);
        c.dead_after = Duration::from_millis(200);
    });
    let mut ext = connected(&r).await;
    let until = tokio::time::Instant::now() + Duration::from_millis(600);
    while tokio::time::Instant::now() < until {
        if ext.recv().await.unwrap()["type"] == "ping" {
            ext.send(json!({"type": "pong"})).await;
        }
    }
    assert!(r.is_connected());
}

#[tokio::test]
async fn extension_requests_use_the_request_timeout() {
    let r = relay_with(|c| {
        c.command_timeout = Duration::from_secs(30);
        c.request_timeout = Duration::from_millis(100);
    });
    let _ext = connected(&r).await;
    let err = r.list_tabs().await.unwrap_err();
    assert!(matches!(err, Error::Timeout(_)), "{err}");
}

/// The real timings: a dead extension is dropped within 15 s of its last message, and a
/// request after that fails in under a second.
#[tokio::test]
#[ignore = "takes 15 s"]
async fn a_dead_extension_is_dropped_within_15s() {
    let r = Arc::new(ExtRelay::new(RelayConfig::default()));
    let (mut ext, task) = link(&r);
    ext.hello().await;
    let last = tokio::time::Instant::now();
    let reader = tokio::spawn(async move { while ext.recv_slow().await.is_some() {} });
    tokio::time::timeout(Duration::from_secs(16), task)
        .await
        .expect("dropped within 15 s")
        .unwrap()
        .unwrap_err();
    assert!(
        last.elapsed() <= Duration::from_millis(15_500),
        "{:?}",
        last.elapsed()
    );
    assert!(!r.is_connected());
    let t = tokio::time::Instant::now();
    r.send(None, "Page.enable", json!({})).await.unwrap_err();
    assert!(t.elapsed() < Duration::from_secs(1));
    reader.await.unwrap();
}

fn attention(id: u64) -> bagent_core::relay::RelayMsg {
    bagent_core::relay::RelayMsg::Attention {
        id,
        kind: "captcha".into(),
        tab_id: Some(7),
        site: "x.test".into(),
        message: "Solve the check on x.test".into(),
    }
}

#[tokio::test]
async fn attention_is_sent_and_cleared() {
    let relay = relay();
    let mut ext = connected(&relay).await;
    relay.attention(attention(2));
    let m = ext.recv_cmd().await.unwrap();
    assert_eq!(
        m,
        json!({"type": "attention", "id": 2, "kind": "captcha", "tab_id": 7,
               "site": "x.test", "message": "Solve the check on x.test"})
    );
    relay.attention_clear(2);
    assert_eq!(
        ext.recv_cmd().await.unwrap(),
        json!({"type": "attention_clear", "id": 2})
    );
}

#[tokio::test]
async fn open_attention_is_sent_again_to_a_new_link() {
    // Raised while the service worker slept: the next link must still show it.
    let relay = relay();
    relay.attention(attention(3));
    relay.attention(attention(4));
    relay.attention_clear(3);
    let mut ext = connected(&relay).await;
    let m = ext.recv_cmd().await.unwrap();
    assert_eq!(
        (m["type"].as_str(), m["id"].as_u64()),
        (Some("attention"), Some(4))
    );
}

#[tokio::test]
async fn side_panel_controls_come_in_and_run_steps_go_out() {
    let relay = relay();
    let mut controls = relay.controls();
    let mut ext = connected(&relay).await;
    ext.send(json!({"type": "takeover", "tab_id": 7, "on": true}))
        .await;
    ext.send(json!({"type": "stop"})).await;
    ext.send(json!({"type": "stop", "task_id": "act:s2"})).await;
    for want in [
        RelayMsg::Takeover {
            tab_id: 7,
            on: true,
        },
        RelayMsg::Stop { task_id: None },
        RelayMsg::Stop {
            task_id: Some("act:s2".into()),
        },
    ] {
        let got = tokio::time::timeout(Duration::from_secs(5), controls.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(got, want);
    }

    // Only run steps and recaps go out this way.
    relay.notify(RelayMsg::Ping);
    relay.notify(RelayMsg::RunStep {
        task_id: "act:mcp-1".into(),
        summary: "Clicking Publish".into(),
        status: "ok".into(),
        tab_id: Some(7),
        ts_ms: 1,
    });
    let m = ext.recv_cmd().await.unwrap();
    assert_eq!(m["type"], "run_step", "{m}");
    assert_eq!(m["summary"], "Clicking Publish");
}

#[tokio::test]
async fn file_access_comes_with_hello_and_on_change() {
    let r = relay();
    assert_eq!(r.file_access(), None);
    let (mut ext, _task) = link(&r);
    ext.send(json!({"type": "hello", "ext_version": "0.4.0", "file_access": false}))
        .await;
    assert_eq!(ext.recv().await.unwrap()["type"], "welcome");
    eventually("file_access not set", || r.file_access() == Some(false)).await;
    ext.send(json!({"type": "file_access", "allowed": true}))
        .await;
    eventually("file_access not updated", || r.file_access() == Some(true)).await;
}

#[tokio::test]
async fn a_fix_comes_in_only_for_an_open_attention() {
    let r = relay();
    let mut controls = r.controls();
    let mut ext = connected(&r).await;
    r.attention(attention(5));
    ext.recv_cmd().await.unwrap();
    // A finished or made-up id is dropped.
    ext.send(json!({"type": "attention_fix", "id": 99})).await;
    ext.send(json!({"type": "attention_decline", "id": 98}))
        .await;
    ext.send(json!({"type": "attention_fix", "id": 5})).await;
    ext.send(json!({"type": "attention_decline", "id": 5}))
        .await;
    for want in [
        RelayMsg::AttentionFix { id: 5 },
        RelayMsg::AttentionDecline { id: 5 },
    ] {
        let got = tokio::time::timeout(Duration::from_secs(5), controls.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(got, want);
    }
}
