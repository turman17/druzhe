//! Direct WebSocket transport: auto-connect to the user's Chrome, or Chrome for Testing in tests.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use bagent_core::{Error, Result};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::sync::{broadcast, mpsc, oneshot};
use tokio::task::JoinHandle;
use tokio_tungstenite::tungstenite::Message;

use crate::{CdpTransport, Event};

const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);
const EVENT_CAPACITY: usize = 1024;

type Reply = oneshot::Sender<Result<Value>>;

#[derive(Default)]
struct Pending {
    closed: bool,
    replies: HashMap<u64, Reply>,
}

type Shared = Arc<Mutex<Pending>>;

fn lock(p: &Shared) -> std::sync::MutexGuard<'_, Pending> {
    // A panic elsewhere must not wedge every later command; the map stays consistent.
    p.lock().unwrap_or_else(PoisonError::into_inner)
}

pub struct WsTransport {
    out: mpsc::UnboundedSender<String>,
    pending: Shared,
    events: broadcast::Sender<Event>,
    next_id: AtomicU64,
    timeout: Duration,
    tasks: [JoinHandle<()>; 2],
}

impl WsTransport {
    pub async fn connect(url: &str) -> Result<Self> {
        let (ws, _) = tokio_tungstenite::connect_async(url)
            .await
            .map_err(|e| Error::Transport(format!("connect {url}: {e}")))?;
        let (mut sink, mut stream) = ws.split();
        let (out, mut out_rx) = mpsc::unbounded_channel::<String>();
        let pending = Shared::default();
        let (events, _) = broadcast::channel(EVENT_CAPACITY);

        let writer = tokio::spawn(async move {
            while let Some(text) = out_rx.recv().await {
                if let Err(e) = sink.send(Message::Text(text.into())).await {
                    tracing::debug!("cdp write: {e}");
                    break;
                }
            }
            let _ = sink.close().await;
        });

        let reader = tokio::spawn({
            let pending = pending.clone();
            let events = events.clone();
            async move {
                while let Some(msg) = stream.next().await {
                    match msg {
                        Ok(Message::Text(t)) => dispatch(t.as_str(), &pending, &events),
                        Ok(Message::Close(_)) => break,
                        Ok(_) => {}
                        Err(e) => {
                            tracing::debug!("cdp read: {e}");
                            break;
                        }
                    }
                }
                // Dropping the reply senders wakes every waiter with a closed-connection error.
                let mut p = lock(&pending);
                p.closed = true;
                p.replies.clear();
            }
        });

        Ok(Self {
            out,
            pending,
            events,
            next_id: AtomicU64::new(1),
            timeout: DEFAULT_TIMEOUT,
            tasks: [writer, reader],
        })
    }

    /// Per-command timeout; Chrome can stall on a hung renderer and the caller must not hang too.
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }
}

fn dispatch(text: &str, pending: &Shared, events: &broadcast::Sender<Event>) {
    let mut v: Value = match serde_json::from_str(text) {
        Ok(v) => v,
        Err(e) => {
            tracing::warn!("cdp: unparsable message: {e}");
            return;
        }
    };
    if let Some(id) = v.get("id").and_then(Value::as_u64) {
        let Some(reply) = lock(pending).replies.remove(&id) else {
            return;
        };
        let res = match v.get("error") {
            Some(err) => Err(Error::Cdp {
                code: err.get("code").and_then(Value::as_i64).unwrap_or(0),
                message: err
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
            }),
            None => Ok(v["result"].take()),
        };
        let _ = reply.send(res);
    } else if let Some(method) = v.get("method").and_then(Value::as_str) {
        let ev = Event {
            session_id: v.get("sessionId").and_then(Value::as_str).map(String::from),
            method: method.to_string(),
            params: v["params"].take(),
        };
        // No subscribers is normal; events are only kept for those listening.
        let _ = events.send(ev);
    }
}

impl Drop for WsTransport {
    fn drop(&mut self) {
        for t in &self.tasks {
            t.abort();
        }
    }
}

#[async_trait]
impl CdpTransport for WsTransport {
    async fn send(&self, session_id: Option<&str>, method: &str, params: Value) -> Result<Value> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let mut msg = json!({"id": id, "method": method, "params": params});
        if let Some(s) = session_id {
            msg["sessionId"] = s.into();
        }
        let (tx, rx) = oneshot::channel();
        {
            let mut p = lock(&self.pending);
            if p.closed {
                return Err(Error::Transport("connection closed".into()));
            }
            p.replies.insert(id, tx);
        }
        if self.out.send(msg.to_string()).is_err() {
            lock(&self.pending).replies.remove(&id);
            return Err(Error::Transport("connection closed".into()));
        }
        match tokio::time::timeout(self.timeout, rx).await {
            Ok(Ok(res)) => res,
            Ok(Err(_)) => Err(Error::Transport(format!(
                "connection closed during {method}"
            ))),
            Err(_) => {
                lock(&self.pending).replies.remove(&id);
                Err(Error::Timeout(format!("{method} after {:?}", self.timeout)))
            }
        }
    }

    fn events(&self) -> broadcast::Receiver<Event> {
        self.events.subscribe()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wait_for_event;
    use futures_util::{SinkExt, StreamExt};
    use serde_json::json;
    use std::future::Future;
    use tokio::net::{TcpListener, TcpStream};
    use tokio_tungstenite::WebSocketStream;
    use tokio_tungstenite::tungstenite::Message;

    type Server = WebSocketStream<TcpStream>;

    /// Fake Chrome: accepts one connection and runs `script` on it.
    async fn serve<F, Fut>(script: F) -> String
    where
        F: FnOnce(Server) -> Fut + Send + 'static,
        Fut: Future<Output = ()> + Send,
    {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (tcp, _) = listener.accept().await.unwrap();
            let ws = tokio_tungstenite::accept_async(tcp).await.unwrap();
            script(ws).await;
        });
        format!("ws://{addr}/devtools/browser/test")
    }

    async fn recv_json(ws: &mut Server) -> Value {
        loop {
            match ws.next().await.unwrap().unwrap() {
                Message::Text(t) => return serde_json::from_str(t.as_str()).unwrap(),
                _ => continue,
            }
        }
    }

    async fn send_json(ws: &mut Server, v: Value) {
        ws.send(Message::Text(v.to_string().into())).await.unwrap();
    }

    #[tokio::test]
    async fn matches_responses_by_id_out_of_order() {
        let url = serve(|mut ws| async move {
            let a = recv_json(&mut ws).await;
            let b = recv_json(&mut ws).await;
            send_json(
                &mut ws,
                json!({"id": b["id"], "result": {"m": b["method"]}}),
            )
            .await;
            send_json(
                &mut ws,
                json!({"id": a["id"], "result": {"m": a["method"]}}),
            )
            .await;
            let _ = ws.next().await;
        })
        .await;
        let t = WsTransport::connect(&url).await.unwrap();
        let (a, b) = tokio::join!(
            t.send(None, "A.one", json!({})),
            t.send(None, "B.two", json!({}))
        );
        assert_eq!(a.unwrap(), json!({"m": "A.one"}));
        assert_eq!(b.unwrap(), json!({"m": "B.two"}));
    }

    #[tokio::test]
    async fn sends_session_id_and_params() {
        let url = serve(|mut ws| async move {
            let m = recv_json(&mut ws).await;
            let echo = json!({"sessionId": m["sessionId"], "params": m["params"]});
            send_json(&mut ws, json!({"id": m["id"], "result": echo})).await;
            let _ = ws.next().await;
        })
        .await;
        let t = WsTransport::connect(&url).await.unwrap();
        let r = t
            .send(Some("S1"), "Page.navigate", json!({"url": "about:blank"}))
            .await
            .unwrap();
        assert_eq!(
            r,
            json!({"sessionId": "S1", "params": {"url": "about:blank"}})
        );
    }

    #[tokio::test]
    async fn maps_protocol_error() {
        let url = serve(|mut ws| async move {
            let m = recv_json(&mut ws).await;
            let err = json!({"code": -32601, "message": "'Nope.x' wasn't found"});
            send_json(&mut ws, json!({"id": m["id"], "error": err})).await;
            let _ = ws.next().await;
        })
        .await;
        let t = WsTransport::connect(&url).await.unwrap();
        let e = t.send(None, "Nope.x", Value::Null).await.unwrap_err();
        assert!(matches!(e, Error::Cdp { code: -32601, .. }), "{e:?}");
    }

    #[tokio::test]
    async fn broadcasts_events_with_session() {
        let url = serve(|mut ws| async move {
            let m = recv_json(&mut ws).await;
            send_json(
                &mut ws,
                json!({"method": "Some.unknownEvent", "params": {}}),
            )
            .await;
            let ev = json!({"method": "Page.loadEventFired", "params": {"timestamp": 1.5},
                            "sessionId": "S9"});
            send_json(&mut ws, ev).await;
            send_json(&mut ws, json!({"id": m["id"], "result": {}})).await;
            let _ = ws.next().await;
        })
        .await;
        let t = WsTransport::connect(&url).await.unwrap();
        let mut rx = t.events();
        t.send(None, "Page.enable", json!({})).await.unwrap();
        let ev = wait_for_event(&mut rx, Duration::from_secs(5), |e| {
            e.method == "Page.loadEventFired"
        })
        .await
        .unwrap();
        assert_eq!(
            ev,
            Event {
                session_id: Some("S9".into()),
                method: "Page.loadEventFired".into(),
                params: json!({"timestamp": 1.5}),
            }
        );
    }

    #[tokio::test]
    async fn close_fails_pending_commands() {
        let url = serve(|mut ws| async move {
            let _ = recv_json(&mut ws).await;
            let _ = ws.close(None).await;
        })
        .await;
        let t = WsTransport::connect(&url).await.unwrap();
        let e = t.send(None, "Page.enable", json!({})).await.unwrap_err();
        assert!(matches!(e, Error::Transport(_)), "{e:?}");
        let e = t.send(None, "Page.enable", json!({})).await.unwrap_err();
        assert!(matches!(e, Error::Transport(_)), "{e:?}");
    }

    #[tokio::test]
    async fn times_out_unanswered_command() {
        let url = serve(|mut ws| async move {
            let _ = recv_json(&mut ws).await;
            let _ = ws.next().await;
        })
        .await;
        let t = WsTransport::connect(&url)
            .await
            .unwrap()
            .with_timeout(Duration::from_millis(100));
        let e = t.send(None, "Page.enable", json!({})).await.unwrap_err();
        assert!(matches!(e, Error::Timeout(_)), "{e:?}");
    }

    #[tokio::test]
    async fn connect_refused_is_transport_error() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        drop(listener);
        let e = WsTransport::connect(&format!("ws://{addr}/x")).await;
        assert!(matches!(e, Err(Error::Transport(_))));
    }
}
