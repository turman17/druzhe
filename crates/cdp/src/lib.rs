//! Thin Chrome DevTools Protocol client. Callers talk to a `CdpTransport` with flat session
//! ids and never use the Browser domain, so the same code runs over a direct WebSocket and
//! over the extension relay (`chrome.debugger` has no Browser domain).

mod discover;
mod launch;
mod target;
mod ws;

use std::time::Duration;

use async_trait::async_trait;
use bagent_core::{Error, Result};
use serde_json::Value;
use tokio::sync::broadcast;

pub use discover::{default_user_data_dirs, discover, parse_devtools_active_port};
pub use launch::{Chrome, background_tests, find_chrome};
pub use target::{activate_target, close_target, create_target, create_target_with};
pub use ws::WsTransport;

/// A CDP event. `params` stays untyped so events from newer Chrome versions never fail to parse.
#[derive(Debug, Clone, PartialEq)]
pub struct Event {
    pub session_id: Option<String>,
    pub method: String,
    pub params: Value,
}

/// Object-safe so the daemon can hold `Arc<dyn CdpTransport>` and pick direct WS or relay at runtime.
#[async_trait]
pub trait CdpTransport: Send + Sync {
    /// Sends one command and waits for its result. `session_id` targets a flat-attached session.
    async fn send(&self, session_id: Option<&str>, method: &str, params: Value) -> Result<Value>;
    /// Subscribes to events received after this call.
    fn events(&self) -> broadcast::Receiver<Event>;
}

/// Waits for the first event matching `pred`. Lagged receivers skip ahead instead of failing
/// because a burst of unrelated events must not abort a wait.
pub async fn wait_for_event(
    rx: &mut broadcast::Receiver<Event>,
    timeout: Duration,
    mut pred: impl FnMut(&Event) -> bool,
) -> Result<Event> {
    let fut = async {
        loop {
            match rx.recv().await {
                Ok(ev) if pred(&ev) => return Ok(ev),
                Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => {}
                Err(broadcast::error::RecvError::Closed) => {
                    return Err(Error::Transport("connection closed".into()));
                }
            }
        }
    };
    tokio::time::timeout(timeout, fut)
        .await
        .map_err(|_| Error::Timeout("waiting for CDP event".into()))?
}
