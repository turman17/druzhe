//! Drives the relay with a fake extension WebSocket client.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use bagent_cdp::CdpTransport;
use bagent_core::Error;
use bagent_relay::{ConfirmPairing, ExtRelay, RelayConfig, proof};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::{self, Message};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

const EXT: &str = "abcdefghijklmnopabcdefghijklmnop";
const OTHER_EXT: &str = "ponmlkjihgfedcbaponmlkjihgfedcba";

struct Confirm {
    answer: bool,
    /// How long the "user" takes to answer.
    delay: Duration,
    codes: Mutex<Vec<String>>,
}

#[async_trait]
impl ConfirmPairing for Confirm {
    async fn confirm(&self, code: &str) -> bool {
        self.codes.lock().unwrap().push(code.to_string());
        tokio::time::sleep(self.delay).await;
        self.answer
    }
}

struct Setup {
    relay: ExtRelay,
    confirm: Arc<Confirm>,
    token_path: PathBuf,
}

fn temp_path(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "bagent-relay-{}-{name}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    dir.join("nested").join("token.json")
}

async fn setup_with(name: &str, answer: bool, tweak: impl FnOnce(&mut RelayConfig)) -> Setup {
    setup_slow(name, answer, Duration::ZERO, tweak).await
}

async fn setup_slow(
    name: &str,
    answer: bool,
    delay: Duration,
    tweak: impl FnOnce(&mut RelayConfig),
) -> Setup {
    let token_path = temp_path(name);
    let mut cfg = RelayConfig::new(&token_path);
    cfg.port = 0;
    cfg.command_timeout = Duration::from_secs(2);
    tweak(&mut cfg);
    let confirm = Arc::new(Confirm {
        answer,
        delay,
        codes: Mutex::default(),
    });
    let relay = ExtRelay::bind(cfg, confirm.clone()).await.unwrap();
    Setup {
        relay,
        confirm,
        token_path,
    }
}

async fn setup(name: &str) -> Setup {
    setup_with(name, true, |_| {}).await
}

type Ws = WebSocketStream<MaybeTlsStream<TcpStream>>;

struct Ext {
    ws: Ws,
}

async fn connect_with(
    addr: SocketAddr,
    host: Option<&str>,
    origin: Option<&str>,
) -> Result<Ext, tungstenite::Error> {
    let mut req = format!("ws://{addr}/extension").into_client_request()?;
    if let Some(h) = host {
        req.headers_mut().insert("host", h.parse().unwrap());
    }
    if let Some(o) = origin {
        req.headers_mut().insert("origin", o.parse().unwrap());
    }
    let (ws, _) = tokio_tungstenite::connect_async(req).await?;
    Ok(Ext { ws })
}

async fn connect(addr: SocketAddr, ext_id: &str) -> Ext {
    connect_with(addr, None, Some(&format!("chrome-extension://{ext_id}")))
        .await
        .unwrap()
}

fn status(err: tungstenite::Error) -> u16 {
    match err {
        tungstenite::Error::Http(resp) => resp.status().as_u16(),
        e => panic!("expected HTTP rejection, got {e}"),
    }
}

impl Ext {
    async fn send(&mut self, v: Value) {
        self.ws
            .send(Message::Text(v.to_string().into()))
            .await
            .unwrap();
    }

    /// Next JSON message, or None once the relay closes the socket.
    async fn recv(&mut self) -> Option<Value> {
        let fut = async {
            while let Some(msg) = self.ws.next().await {
                match msg {
                    Ok(Message::Text(t)) => return Some(serde_json::from_str(t.as_str()).unwrap()),
                    Ok(Message::Close(_)) | Err(_) => return None,
                    Ok(_) => {}
                }
            }
            None
        };
        tokio::time::timeout(Duration::from_secs(5), fut)
            .await
            .expect("relay sent nothing")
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

    /// The relay pings right after activating a connection; that is our "ready" signal.
    async fn ready(&mut self) {
        assert_eq!(self.recv().await.unwrap()["type"], "ping");
    }

    /// Unpaired hello: asks to pair.
    async fn hello(&mut self) {
        self.send(json!({"type": "hello", "ext_version": "0.1.0"}))
            .await;
    }

    /// Paired hello and challenge-response with `token`. Returns whether the daemon's proof
    /// checked out; the extension answers either way so the daemon side can be tested.
    async fn auth(&mut self, token: &str) -> bool {
        let mine = format!("ext-nonce-{}", std::process::id());
        self.send(json!({"type": "hello", "nonce": mine, "ext_version": "0.1.0"}))
            .await;
        let Some(ch) = self.recv().await else {
            return false;
        };
        assert_eq!(ch["type"], "challenge", "{ch}");
        let theirs = ch["nonce"].as_str().unwrap().to_string();
        assert!(!ch.to_string().contains(token), "token sent in clear");
        let ok = ch["proof"] == proof(token, "daemon", &mine, &theirs).unwrap();
        self.send(
            json!({"type": "auth", "proof": proof(token, "extension", &theirs, &mine).unwrap()}),
        )
        .await;
        ok
    }
}

/// Pairs a fresh extension without confirming the code in its popup: it never answers.
async fn pair_unconfirmed(s: &Setup) -> (Ext, String) {
    let mut ext = connect(s.relay.local_addr(), EXT).await;
    ext.hello().await;
    let pair = ext.recv().await.unwrap();
    assert_eq!(pair["type"], "pair");
    let paired = ext.recv().await.unwrap();
    assert_eq!(paired["type"], "paired");
    let token = paired["token"].as_str().unwrap().to_string();
    ext.ready().await;
    (ext, token)
}

/// Pairs a fresh extension and returns the token, leaving the connection active. The
/// extension acks with a pong, as it does once the user confirmed the code.
async fn pair(s: &Setup) -> (Ext, String) {
    let (mut ext, token) = pair_unconfirmed(s).await;
    ext.send(json!({"type": "pong"})).await;
    (ext, token)
}

async fn eventually(what: &str, mut f: impl FnMut() -> bool) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while !f() {
        assert!(tokio::time::Instant::now() < deadline, "{what}");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

/// Pairs, then reconnects with the token like a restarted extension.
async fn paired_ext(s: &Setup) -> Ext {
    let (_old, token) = pair(s).await;
    let mut ext = connect(s.relay.local_addr(), EXT).await;
    assert!(ext.auth(&token).await);
    ext.ready().await;
    ext
}

#[tokio::test]
async fn rejects_foreign_host() {
    let s = setup("host").await;
    let addr = s.relay.local_addr();
    let host = format!("evil.test:{}", addr.port());
    let origin = format!("chrome-extension://{EXT}");
    let err = connect_with(addr, Some(&host), Some(&origin))
        .await
        .err()
        .unwrap();
    assert_eq!(status(err), 403);
}

#[tokio::test]
async fn accepts_localhost_host() {
    let s = setup("localhost").await;
    let addr = s.relay.local_addr();
    let host = format!("localhost:{}", addr.port());
    let origin = format!("chrome-extension://{EXT}");
    assert!(connect_with(addr, Some(&host), Some(&origin)).await.is_ok());
}

#[tokio::test]
async fn rejects_missing_or_web_origin() {
    let s = setup("origin").await;
    let addr = s.relay.local_addr();
    let err = connect_with(addr, None, None).await.err().unwrap();
    assert_eq!(status(err), 403);
    let err = connect_with(addr, None, Some("https://evil.test"))
        .await
        .err()
        .unwrap();
    assert_eq!(status(err), 403);
}

#[tokio::test]
async fn pairing_issues_token_and_stores_it_private() {
    let s = setup("pair").await;
    let mut ext = connect(s.relay.local_addr(), EXT).await;
    ext.hello().await;

    let pair = ext.recv().await.unwrap();
    assert_eq!(pair["type"], "pair");
    let code = pair["code"].as_str().unwrap();
    assert_eq!(code.len(), 6);
    assert!(code.bytes().all(|b| b.is_ascii_digit()));

    let paired = ext.recv().await.unwrap();
    assert_eq!(paired["type"], "paired");
    let token = paired["token"].as_str().unwrap();
    assert_eq!(token.len(), 64);
    assert!(token.bytes().all(|b| b.is_ascii_hexdigit()));
    assert_eq!(*s.confirm.codes.lock().unwrap(), vec![code.to_string()]);

    let stored = std::fs::read_to_string(&s.token_path).unwrap();
    assert!(stored.contains(token));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&s.token_path)
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    ext.ready().await;
    assert!(s.relay.is_connected());
}

#[tokio::test]
async fn declined_pairing_closes_and_stores_nothing() {
    let s = setup_with("decline", false, |_| {}).await;
    let mut ext = connect(s.relay.local_addr(), EXT).await;
    ext.hello().await;
    assert_eq!(ext.recv().await.unwrap()["type"], "pair");
    assert_eq!(ext.recv().await, None);
    assert!(!s.token_path.exists());
    assert!(!s.relay.is_connected());
}

#[tokio::test]
async fn wrong_token_is_rejected() {
    let s = setup("badtoken").await;
    let (_ext, token) = pair(&s).await;
    let mut bad = connect(s.relay.local_addr(), EXT).await;
    let mut wrong = token.clone();
    wrong.replace_range(0..1, if token.starts_with('0') { "1" } else { "0" });
    // The daemon's proof does not verify under the wrong token, and its own is refused.
    assert!(!bad.auth(&wrong).await);
    assert_eq!(bad.recv().await, None);
}

#[tokio::test]
async fn paired_hello_without_a_daemon_token_is_refused() {
    let s = setup("no-daemon-token").await;
    let mut ext = connect(s.relay.local_addr(), EXT).await;
    assert!(!ext.auth("0".repeat(64).as_str()).await);
    assert!(!s.relay.is_connected());
}

#[tokio::test]
async fn hello_must_be_answered_by_auth_before_anything_else() {
    let s = setup("auth-first").await;
    let (_ext, _token) = pair(&s).await;
    let mut ext = connect(s.relay.local_addr(), EXT).await;
    ext.send(json!({"type": "hello", "nonce": "n", "ext_version": "0.1.0"}))
        .await;
    assert_eq!(ext.recv().await.unwrap()["type"], "challenge");
    ext.send(json!({"type": "pong"})).await;
    assert_eq!(ext.recv().await, None);
}

#[tokio::test]
async fn no_repairing_while_a_token_exists() {
    let s = setup("no-repair").await;
    let (_ext, token) = pair(&s).await;
    let mut other = connect(s.relay.local_addr(), EXT).await;
    other.hello().await;
    assert_eq!(other.recv().await, None, "no pair code offered");
    assert_eq!(s.confirm.codes.lock().unwrap().len(), 1);
    assert!(
        std::fs::read_to_string(&s.token_path)
            .unwrap()
            .contains(&token)
    );
}

#[tokio::test]
async fn a_token_the_extension_never_confirmed_is_dropped_on_close() {
    // L17: otherwise re-pairing is refused until `bagent unpair`.
    let s = setup("unconfirmed").await;
    let (ext, _) = pair_unconfirmed(&s).await;
    drop(ext);
    eventually("token not dropped", || !s.token_path.exists()).await;
    let (_ext, _) = pair(&s).await;
    assert_eq!(s.confirm.codes.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn a_confirmed_token_survives_the_socket_closing() {
    let s = setup("confirmed").await;
    let (ext, token) = pair(&s).await;
    // The daemon reads the pong before the close.
    drop(ext);
    eventually("still connected", || !s.relay.is_connected()).await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(
        std::fs::read_to_string(&s.token_path)
            .unwrap()
            .contains(&token)
    );
}

#[tokio::test]
async fn unpair_lets_the_user_pair_again() {
    let s = setup("unpair").await;
    let (_ext, token) = pair(&s).await;
    s.relay.unpair().unwrap();
    assert!(!s.token_path.exists());
    let (_ext, new_token) = pair(&s).await;
    assert_ne!(token, new_token);
}

#[tokio::test]
async fn only_one_pairing_at_a_time() {
    let s = setup_slow("single", true, Duration::from_millis(500), |_| {}).await;
    let mut first = connect(s.relay.local_addr(), EXT).await;
    first.hello().await;
    assert_eq!(first.recv().await.unwrap()["type"], "pair");
    let mut second = connect(s.relay.local_addr(), EXT).await;
    second.hello().await;
    assert_eq!(second.recv().await, None);
    assert_eq!(first.recv().await.unwrap()["type"], "paired");
    assert_eq!(s.confirm.codes.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn unanswered_pairing_times_out() {
    let s = setup_slow("pair-timeout", true, Duration::from_secs(30), |c| {
        c.pair_timeout = Duration::from_millis(100)
    })
    .await;
    let mut ext = connect(s.relay.local_addr(), EXT).await;
    ext.hello().await;
    assert_eq!(ext.recv().await.unwrap()["type"], "pair");
    assert_eq!(ext.recv().await, None);
    assert!(!s.token_path.exists());
    // The slot is free again.
    let mut again = connect(s.relay.local_addr(), EXT).await;
    again.hello().await;
    assert_eq!(again.recv().await.unwrap()["type"], "pair");
}

#[tokio::test]
async fn extension_version_and_last_seen_are_kept() {
    let s = setup("extinfo").await;
    assert!(s.relay.extension_info().is_none());
    let mut ext = paired_ext(&s).await;
    let first = s.relay.extension_info().unwrap();
    assert_eq!(first.version, "0.1.0");
    tokio::time::sleep(Duration::from_millis(5)).await;
    ext.send(json!({"type": "pong"})).await;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while s.relay.extension_info().unwrap().last_seen == first.last_seen {
        assert!(
            tokio::time::Instant::now() < deadline,
            "last_seen not updated"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    drop(ext);
    // Still reported after the extension goes away.
    assert_eq!(s.relay.extension_info().unwrap().version, "0.1.0");
}

#[tokio::test]
async fn token_survives_restart() {
    let s = setup("restart").await;
    let (_ext, token) = pair(&s).await;
    let path = s.token_path.clone();
    drop(s);

    let mut cfg = RelayConfig::new(&path);
    cfg.port = 0;
    let confirm = Arc::new(Confirm {
        answer: false,
        delay: Duration::ZERO,
        codes: Mutex::default(),
    });
    let relay = ExtRelay::bind(cfg, confirm).await.unwrap();
    let mut ext = connect(relay.local_addr(), EXT).await;
    assert!(ext.auth(&token).await);
    ext.ready().await;
    assert!(relay.is_connected());
}

#[tokio::test]
async fn after_pairing_only_paired_extension_id_is_allowed() {
    let s = setup("origin-after").await;
    let _ = pair(&s).await;
    let addr = s.relay.local_addr();
    let err = connect_with(addr, None, Some(&format!("chrome-extension://{OTHER_EXT}")))
        .await
        .err()
        .unwrap();
    assert_eq!(status(err), 403);
}

#[tokio::test]
async fn configured_extension_id_is_enforced_before_pairing() {
    let s = setup_with("cfg-id", true, |c| c.extension_id = Some(EXT.into())).await;
    let addr = s.relay.local_addr();
    let err = connect_with(addr, None, Some(&format!("chrome-extension://{OTHER_EXT}")))
        .await
        .err()
        .unwrap();
    assert_eq!(status(err), 403);
}

#[tokio::test]
async fn send_without_extension_fails() {
    let s = setup("noext").await;
    let err = s
        .relay
        .send(None, "Page.enable", json!({}))
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Transport(_)), "{err}");
}

#[tokio::test]
async fn send_round_trips_cdp_by_id() {
    let s = setup("send").await;
    let mut ext = paired_ext(&s).await;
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
    let v = s
        .relay
        .send(Some("S1"), "Runtime.evaluate", json!({"expression": "1+1"}))
        .await
        .unwrap();
    assert_eq!(v, json!({"value": 2}));
    let err = s
        .relay
        .send(None, "Page.bogus", json!({}))
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Cdp { code: -32000, .. }), "{err}");
    fake.await.unwrap();
}

#[tokio::test]
async fn send_times_out() {
    let s = setup_with("timeout", true, |c| {
        c.command_timeout = Duration::from_millis(100)
    })
    .await;
    let _ext = paired_ext(&s).await;
    let err = s
        .relay
        .send(None, "Page.enable", json!({}))
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Timeout(_)), "{err}");
}

#[tokio::test]
async fn events_are_broadcast_with_session_id() {
    let s = setup("events").await;
    let mut ext = paired_ext(&s).await;
    let mut rx = s.relay.events();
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
    let s = setup("attach").await;
    let mut ext = paired_ext(&s).await;
    let fake = tokio::spawn(async move {
        let cmd = ext.recv_cmd().await.unwrap();
        assert_eq!(cmd, json!({"type": "attach", "tab_id": 7}));
        // An unrelated tab's notice must not complete the wait.
        ext.send(json!({"type": "attached", "tab_id": 8})).await;
        ext.send(json!({"type": "attached", "tab_id": 7})).await;
        ext
    });
    s.relay.attach(7).await.unwrap();
    fake.await.unwrap();
}

#[tokio::test]
async fn attach_fails_on_detached() {
    let s = setup("detached").await;
    let mut ext = paired_ext(&s).await;
    let fake = tokio::spawn(async move {
        ext.recv_cmd().await.unwrap();
        ext.send(json!({"type": "detached", "tab_id": 7, "reason": "canceled_by_user"}))
            .await;
        ext
    });
    let err = s.relay.attach(7).await.unwrap_err();
    assert!(err.to_string().contains("canceled_by_user"), "{err}");
    fake.await.unwrap();
}

#[tokio::test]
async fn list_tabs_returns_tabs() {
    let s = setup("tabs").await;
    let mut ext = paired_ext(&s).await;
    let fake = tokio::spawn(async move {
        assert_eq!(ext.recv_cmd().await.unwrap(), json!({"type": "list_tabs"}));
        ext.send(json!({"type": "tabs", "tabs": [
            {"id": 7, "url": "https://x.test/", "title": "X", "active": true}
        ]}))
        .await;
        ext
    });
    let tabs = s.relay.list_tabs().await.unwrap();
    assert_eq!(tabs.len(), 1);
    assert_eq!(tabs[0].id, 7);
    assert!(tabs[0].active);
    fake.await.unwrap();
}

#[tokio::test]
async fn new_connection_replaces_old_and_fails_pending() {
    let s = setup("replace").await;
    let (_first, token) = pair(&s).await;
    let mut old = connect(s.relay.local_addr(), EXT).await;
    assert!(old.auth(&token).await);
    old.ready().await;

    let relay = Arc::new(s.relay);
    let pending = tokio::spawn({
        let relay = relay.clone();
        async move { relay.send(None, "Page.enable", json!({})).await }
    });
    assert_eq!(old.recv_cmd().await.unwrap()["method"], "Page.enable");

    let mut new = connect(relay.local_addr(), EXT).await;
    assert!(new.auth(&token).await);
    new.ready().await;

    let err = pending.await.unwrap().unwrap_err();
    assert!(matches!(err, Error::Transport(_)), "{err}");
    assert_eq!(old.recv_cmd().await, None);

    let fake = tokio::spawn(async move {
        let cmd = new.recv_cmd().await.unwrap();
        new.send(json!({"type": "cdp_result", "id": cmd["id"], "result": {}}))
            .await;
        new
    });
    relay.send(None, "Page.enable", json!({})).await.unwrap();
    fake.await.unwrap();
}

#[tokio::test]
async fn pings_periodically() {
    let s = setup_with("ping", true, |c| {
        c.ping_interval = Duration::from_millis(50)
    })
    .await;
    let mut ext = paired_ext(&s).await;
    ext.ready().await;
    ext.send(json!({"type": "pong"})).await;
    ext.ready().await;
    assert!(s.relay.is_connected());
}

/// The same vector is checked in extension/test/auth.test.ts, so both sides agree.
#[test]
fn proof_matches_the_shared_vector() {
    assert_eq!(proof("tok", "daemon", "a", "b").unwrap(), PROOF_VECTOR);
}

const PROOF_VECTOR: &str = "7d26f42f6c451c2b603dd089593867bacb62aec4439a1cfbd823c8dec44c41ee";
