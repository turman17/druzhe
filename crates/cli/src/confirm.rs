//! How the daemon asks the user. Action confirmations go to a queue when a UI or MCP client
//! is listening, else to the fallbacks in order (native dialog, then the terminal).

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use async_trait::async_trait;
use bagent_core::{Confirm, ConfirmRequest, Decision, Result};
use bagent_guard::ChannelConfirm;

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

#[cfg(test)]
mod tests {
    use super::*;
    use bagent_core::Error;
    use std::time::Duration;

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
}
