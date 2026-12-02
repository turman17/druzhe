//! How the daemon asks the user. Action confirmations go to a queue when a UI or MCP client
//! is listening, else to the fallbacks in order (native dialog, then the terminal). Pairing
//! codes wait in a slot for `bagent pair` to confirm.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use bagent_core::{Confirm, ConfirmRequest, Decision, Result};
use bagent_guard::ChannelConfirm;
use bagent_relay::ConfirmPairing;
use tokio::sync::{Notify, oneshot};

use crate::lock;

pub struct ConfirmChain {
    pub channel: ChannelConfirm,
    /// Set once someone took the queue's receiver (dashboard, MCP elicitation).
    pub listening: Arc<AtomicBool>,
    pub fallbacks: Vec<Arc<dyn Confirm>>,
}

#[async_trait]
impl Confirm for ConfirmChain {
    async fn confirm(&self, req: &ConfirmRequest) -> Result<Decision> {
        if self.listening.load(Ordering::SeqCst) {
            return self.channel.confirm(req).await;
        }
        Ok(ask_fallbacks(&self.fallbacks, req).await)
    }
}

/// Asks each of `fallbacks` in order until one answers. Nobody could be asked: deny, never
/// act without a human.
pub(crate) async fn ask_fallbacks(
    fallbacks: &[Arc<dyn Confirm>],
    req: &ConfirmRequest,
) -> Decision {
    for f in fallbacks {
        match f.confirm(req).await {
            Ok(d) => return d,
            Err(e) => tracing::warn!("confirm fallback failed: {e}"),
        }
    }
    Decision::Deny
}

struct Pending {
    code: String,
    reply: oneshot::Sender<bool>,
}

/// Holds the pairing code the relay wants confirmed until `bagent pair` answers or it times out.
pub struct PairingSlot {
    pending: Mutex<Option<Pending>>,
    arrived: Notify,
    timeout: Duration,
}

impl PairingSlot {
    pub fn new(timeout: Duration) -> Self {
        Self {
            pending: Mutex::new(None),
            arrived: Notify::new(),
            timeout,
        }
    }

    fn current(&self) -> Option<String> {
        lock(&self.pending)
            .as_ref()
            .filter(|p| !p.reply.is_closed())
            .map(|p| p.code.clone())
    }

    /// The code waiting for confirmation, waiting up to `wait` for one to arrive.
    pub async fn wait_code(&self, wait: Duration) -> Option<String> {
        let deadline = tokio::time::Instant::now() + wait;
        loop {
            // Register interest before checking so a code arriving in between is not missed.
            let notified = self.arrived.notified();
            if let Some(c) = self.current() {
                return Some(c);
            }
            if tokio::time::timeout_at(deadline, notified).await.is_err() {
                return None;
            }
        }
    }

    /// Answers the pending pairing if `code` is the one shown. False if nothing matched.
    pub fn answer(&self, code: &str, approve: bool) -> bool {
        let mut p = lock(&self.pending);
        match p.take() {
            Some(pending) if pending.code == code => pending.reply.send(approve).is_ok(),
            other => {
                *p = other;
                false
            }
        }
    }
}

#[async_trait]
impl ConfirmPairing for PairingSlot {
    async fn confirm(&self, code: &str) -> bool {
        let (reply, rx) = oneshot::channel();
        *lock(&self.pending) = Some(Pending {
            code: code.to_string(),
            reply,
        });
        self.arrived.notify_waiters();
        let ok = matches!(tokio::time::timeout(self.timeout, rx).await, Ok(Ok(true)));
        let mut p = lock(&self.pending);
        if p.as_ref().is_some_and(|p| p.code == code) {
            *p = None;
        }
        ok
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bagent_core::Error;

    fn req() -> ConfirmRequest {
        ConfirmRequest {
            summary: "click \"Submit\"".into(),
            origin: "https://x.test".into(),
            reason: "submit".into(),
            action: bagent_core::Action::Click {
                target: bagent_core::Ref(2).into(),
            },
            run_id: None,
            task_id: "act".into(),
        }
    }

    struct Failing;
    #[async_trait]
    impl Confirm for Failing {
        async fn confirm(&self, _: &ConfirmRequest) -> Result<Decision> {
            Err(Error::Other("no dialog".into()))
        }
    }

    struct Always(Decision);
    #[async_trait]
    impl Confirm for Always {
        async fn confirm(&self, _: &ConfirmRequest) -> Result<Decision> {
            Ok(self.0)
        }
    }

    fn chain(
        fallbacks: Vec<Arc<dyn Confirm>>,
    ) -> (
        ConfirmChain,
        tokio::sync::mpsc::Receiver<bagent_guard::PendingConfirm>,
    ) {
        let (channel, rx) = ChannelConfirm::new(Duration::from_secs(5));
        let c = ConfirmChain {
            channel,
            listening: Arc::default(),
            fallbacks,
        };
        (c, rx)
    }

    #[tokio::test]
    async fn falls_back_in_order() {
        let (c, _rx) = chain(vec![Arc::new(Failing), Arc::new(Always(Decision::Approve))]);
        assert_eq!(c.confirm(&req()).await.unwrap(), Decision::Approve);
    }

    #[tokio::test]
    async fn no_working_fallback_denies() {
        let (c, _rx) = chain(vec![Arc::new(Failing)]);
        assert_eq!(c.confirm(&req()).await.unwrap(), Decision::Deny);
    }

    #[tokio::test]
    async fn listener_gets_the_request() {
        let (c, mut rx) = chain(vec![Arc::new(Always(Decision::Deny))]);
        c.listening.store(true, Ordering::SeqCst);
        tokio::spawn(async move {
            let p = rx.recv().await.unwrap();
            assert_eq!(p.req.reason, "submit");
            p.respond(Decision::Approve);
        });
        assert_eq!(c.confirm(&req()).await.unwrap(), Decision::Approve);
    }

    #[tokio::test]
    async fn pairing_code_confirmed_by_answer() {
        let slot = Arc::new(PairingSlot::new(Duration::from_secs(5)));
        let s = slot.clone();
        let asked = tokio::spawn(async move { s.confirm("123456").await });
        let code = slot.wait_code(Duration::from_secs(5)).await.unwrap();
        assert_eq!(code, "123456");
        assert!(!slot.answer("000000", true), "wrong code must not answer");
        assert!(slot.answer("123456", true));
        assert!(asked.await.unwrap());
    }

    #[tokio::test]
    async fn pairing_times_out_as_deny() {
        let slot = PairingSlot::new(Duration::from_millis(20));
        assert!(!slot.confirm("1").await);
        assert_eq!(slot.wait_code(Duration::from_millis(10)).await, None);
    }
}
