//! How the daemon asks the user. A [`ConfirmHub`] offers each confirmation to every place the
//! user can answer at once: subscribers (the dashboard, MCP elicitation) get a [`Ticket`],
//! the extension popup gets a `confirm_ask`, and the fallbacks run (native dialog, then the
//! terminal). The first answer wins and the rest are withdrawn: tickets report it, the popup
//! gets `confirm_cancel`, and the dialog's future is dropped (which kills it). No answer
//! within the timeout is `approval_timeout`, never a deny. Only the user reaches these
//! channels, never a tool or page.

use std::collections::{BTreeSet, HashMap};
use std::future::Future;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use bagent_core::relay::{RelayMsg, Remember};
use bagent_core::{Code, Confirm, ConfirmRequest, Decision, Error, Result};
use bagent_guard::{clean, clean_sending, unanswered};
use bagent_relay::ExtRelay;
use tokio::sync::{mpsc, oneshot, watch};

use crate::{lock, now_ms};

pub struct ConfirmHub {
    inner: Arc<Inner>,
}

struct Inner {
    timeout: Duration,
    fallbacks: Vec<Arc<dyn Confirm>>,
    /// Ask the fallbacks (the native dialog) even while the extension or dashboard can answer.
    native_dialog: AtomicBool,
    next_id: AtomicU64,
    /// Questions waiting for an answer, by id.
    open: Mutex<HashMap<u64, Open>>,
    subscribers: Mutex<Vec<Subscriber>>,
    popup: Mutex<Option<Arc<ExtRelay>>>,
    /// Where each human answer's delay is appended, for the dashboard's median.
    answers: Mutex<Option<PathBuf>>,
}

/// Where tickets go, and which questions it takes.
struct Subscriber {
    tx: mpsc::UnboundedSender<Ticket>,
    wants: Box<dyn Fn(&ConfirmRequest) -> bool + Send + Sync>,
}

struct Open {
    answer: oneshot::Sender<(Decision, Option<Remember>)>,
    /// Dropped when the question ends, which tells every ticket.
    _done: watch::Sender<()>,
}

/// One question as a subscriber sees it. Answering a finished one does nothing.
#[derive(Debug)]
pub struct Ticket {
    pub id: u64,
    pub req: ConfirmRequest,
    /// Unix ms after which the question counts as denied.
    pub expires_at: u64,
    done: watch::Receiver<()>,
    hub: Weak<Inner>,
}

impl Ticket {
    /// Answers the question; false if it was already answered, timed out or withdrawn.
    pub fn respond(&self, d: Decision) -> bool {
        self.respond_remembering(d, None)
    }

    /// [`Self::respond`], with the user's choice to always allow or always ask for this
    /// element on this site.
    pub fn respond_remembering(&self, d: Decision, remember: Option<Remember>) -> bool {
        self.hub
            .upgrade()
            .is_some_and(|h| h.answer(self.id, d, remember))
    }

    /// The question ended (answered anywhere, timed out, or its run was cancelled).
    pub fn is_withdrawn(&self) -> bool {
        self.done.has_changed().is_err()
    }

    /// Resolves once the question has ended.
    pub fn withdrawn(&self) -> impl Future<Output = ()> + Send + 'static {
        let mut done = self.done.clone();
        async move { while done.changed().await.is_ok() {} }
    }
}

impl ConfirmHub {
    pub fn new(timeout: Duration, fallbacks: Vec<Arc<dyn Confirm>>) -> Arc<Self> {
        Arc::new(Self {
            inner: Arc::new(Inner {
                timeout,
                fallbacks,
                native_dialog: AtomicBool::new(false),
                next_id: AtomicU64::new(1),
                open: Mutex::default(),
                subscribers: Mutex::default(),
                popup: Mutex::default(),
                answers: Mutex::default(),
            }),
        })
    }

    /// Off (the default), the native dialog only asks when nobody else can: no extension
    /// popup and no dashboard. On, it asks next to them, as `[approvals] native_dialog`.
    pub fn set_native_dialog(&self, on: bool) {
        self.inner.native_dialog.store(on, Ordering::Relaxed);
    }

    /// Every question from now on arrives here until the receiver is dropped.
    pub fn subscribe(&self) -> mpsc::UnboundedReceiver<Ticket> {
        self.subscribe_where(|_| true)
    }

    /// [`Self::subscribe`] to the questions `wants` takes only; the others never count it as
    /// someone who can answer.
    pub fn subscribe_where(
        &self,
        wants: impl Fn(&ConfirmRequest) -> bool + Send + Sync + 'static,
    ) -> mpsc::UnboundedReceiver<Ticket> {
        let (tx, rx) = mpsc::unbounded_channel();
        lock(&self.inner.subscribers).push(Subscriber {
            tx,
            wants: Box::new(wants),
        });
        rx
    }

    /// Appends `{ts_ms, answer_ms, approved}` to `path` for each question a human answered.
    pub fn log_answers(&self, path: PathBuf) {
        *lock(&self.inner.answers) = Some(path);
    }

    /// Asks in the extension popup too, and takes its answers.
    pub fn set_popup(&self, relay: Arc<ExtRelay>) {
        let mut answers = relay.confirm_answers();
        *lock(&self.inner.popup) = Some(relay);
        let hub = Arc::downgrade(&self.inner);
        tokio::spawn(async move {
            loop {
                match answers.recv().await {
                    Ok((id, approve, remember)) => {
                        let Some(hub) = hub.upgrade() else { return };
                        let d = if approve {
                            Decision::Approve
                        } else {
                            Decision::Deny
                        };
                        hub.answer(id, d, remember);
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
                }
            }
        });
    }
}

impl Inner {
    fn answer(&self, id: u64, d: Decision, remember: Option<Remember>) -> bool {
        match lock(&self.open).remove(&id) {
            Some(o) => o.answer.send((d, remember)).is_ok(),
            None => {
                tracing::debug!("confirm: answer to unknown or finished question {id}");
                false
            }
        }
    }

    fn log_answer(&self, took: Duration, d: Decision) {
        let Some(path) = lock(&self.answers).clone() else {
            return;
        };
        let line = crate::overview::AnswerLine {
            ts_ms: now_ms(),
            answer_ms: took.as_millis() as u64,
            approved: d == Decision::Approve,
        };
        if let Err(e) = crate::overview::append(&path, &line) {
            tracing::warn!("answer time not written: {e:#}");
        }
    }

    fn popup(&self) -> Option<Arc<ExtRelay>> {
        lock(&self.popup).clone()
    }
}

/// Ends question `id` however the ask ends (answer, timeout, or the asker dropped).
struct Asking<'a> {
    hub: &'a Inner,
    id: u64,
}

impl Drop for Asking<'_> {
    fn drop(&mut self) {
        lock(&self.hub.open).remove(&self.id);
        if let Some(p) = self.hub.popup() {
            p.confirm_cancel(self.id);
        }
    }
}

#[async_trait]
impl Confirm for ConfirmHub {
    async fn confirm(&self, req: &ConfirmRequest) -> Result<Decision> {
        let hub = &*self.inner;
        let id = hub.next_id.fetch_add(1, Ordering::Relaxed);
        let expires_at = now_ms() + hub.timeout.as_millis() as u64;
        let (answer, answered) = oneshot::channel();
        let (done_tx, done) = watch::channel(());
        lock(&hub.open).insert(
            id,
            Open {
                answer,
                _done: done_tx,
            },
        );
        let _asking = Asking { hub, id };

        let mut listeners = false;
        lock(&hub.subscribers).retain(|s| {
            if !(s.wants)(req) {
                return !s.tx.is_closed();
            }
            let t = Ticket {
                id,
                req: req.clone(),
                expires_at,
                done: done.clone(),
                hub: Arc::downgrade(&self.inner),
            };
            let up = s.tx.send(t).is_ok();
            listeners |= up;
            up
        });
        if let Some(p) = hub.popup() {
            listeners |= p.is_connected();
            p.confirm_ask(ask_msg(id, req, expires_at));
        }

        let asked = Instant::now();
        let fallbacks = async {
            if listeners && !hub.native_dialog.load(Ordering::Relaxed) {
                return std::future::pending().await;
            }
            match ask_fallbacks(&hub.fallbacks, req).await {
                Some(d) => Ok(d),
                // Nobody else to ask either: refuse now, never act without a human.
                None if !listeners => Err(()),
                None => std::future::pending().await,
            }
        };
        let decision = tokio::time::timeout(hub.timeout, async {
            tokio::select! {
                Ok((d, remember)) = answered => {
                    // The guard that asked keeps it for the element it asked about.
                    if let Some(r) = remember {
                        bagent_guard::remember_answer(r);
                    }
                    Ok(d)
                }
                d = fallbacks => d,
            }
        })
        .await;
        match decision {
            Ok(Ok(d)) => {
                hub.log_answer(asked.elapsed(), d);
                Ok(d)
            }
            // Not a "no" from the user: the host must not report it as one.
            Ok(Err(())) => Err(Error::Denied(format!(
                "{}: nobody answered the confirmation (no dashboard or popup open, and no \
                 dialog or terminal answer)",
                Code::ApprovalTimeout
            ))),
            Err(_) => Err(unanswered(hub.timeout)),
        }
    }
}

/// The popup's question. Page-derived text is cleaned as for every other channel.
fn ask_msg(id: u64, req: &ConfirmRequest, expires_at: u64) -> RelayMsg {
    RelayMsg::ConfirmAsk {
        id,
        summary: clean(&req.summary),
        origin: clean(&req.origin),
        // The popup has one line for why: what Druzhe learned about the button goes with it.
        reason: match &req.learned {
            Some(l) => clean(&format!("{} · {l}", req.reason)),
            None => clean(&req.reason),
        },
        keys: profile_keys(&req.action),
        expires_at,
        // Only the user sees the popup: their own values show (ADR 0014).
        sending: req.shown().map(clean_sending),
    }
}

/// The `{{profile.x}}` placeholders an action would fill, in order, each once.
fn profile_keys(action: &bagent_core::Action) -> Vec<String> {
    let text = serde_json::to_string(action).unwrap_or_default();
    let mut keys = BTreeSet::new();
    let mut rest = text.as_str();
    while let Some(start) = rest.find("{{profile.") {
        rest = &rest[start..];
        let Some(end) = rest.find("}}") else { break };
        keys.insert(rest[..end + 2].to_string());
        rest = &rest[end + 2..];
    }
    keys.into_iter().collect()
}

/// Asks each of `fallbacks` in order until one answers; None if none could ask.
pub(crate) async fn ask_fallbacks(
    fallbacks: &[Arc<dyn Confirm>],
    req: &ConfirmRequest,
) -> Option<Decision> {
    for f in fallbacks {
        match f.confirm(req).await {
            Ok(d) => return Some(d),
            // Asked, but nobody answered: asking the next one would ask again.
            Err(e) if e.code() == Some(Code::ApprovalTimeout) => return None,
            Err(e) => tracing::warn!("confirm fallback failed: {e}"),
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use bagent_core::Error;
    use bagent_relay::RelayConfig;
    use serde_json::{Value, json};
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    fn req() -> ConfirmRequest {
        ConfirmRequest {
            learned: None,
            summary: "click \"Submit\"\u{202E}".into(),
            origin: "https://x.test".into(),
            reason: "submit".into(),
            action: bagent_core::Action::Fill {
                target: bagent_core::Ref(2).into(),
                value: "{{profile.email}} {{profile.name}} {{profile.email}}".into(),
            },
            run_id: None,
            task_id: "act".into(),
            sending: None,
            revealed: None,
        }
    }

    #[test]
    fn the_popup_question_carries_what_will_be_sent_cleaned() {
        let mut r = req();
        r.sending = Some(bagent_core::Sending {
            method: "POST".into(),
            url: "https://x.test/p".into(),
            fields: vec![bagent_core::Field {
                name: "title".into(),
                value: "a\u{202E}b".into(),
            }],
            truncated: false,
        });
        let RelayMsg::ConfirmAsk { sending, .. } = ask_msg(1, &r, 0) else {
            unreachable!()
        };
        let s = sending.unwrap();
        assert_eq!(
            (s.url.as_str(), s.fields[0].value.as_str()),
            ("https://x.test/p", "a b")
        );
    }

    #[test]
    fn the_popup_question_shows_the_real_values() {
        let field = |v: &str| bagent_core::Sending {
            method: "POST".into(),
            url: "https://x.test/p".into(),
            fields: vec![bagent_core::Field {
                name: "from".into(),
                value: v.into(),
            }],
            truncated: false,
        };
        let mut r = req();
        r.sending = Some(field("{{profile.email}}"));
        r.revealed = Some(bagent_core::Revealed(field("me@x.test")));
        let RelayMsg::ConfirmAsk { sending, .. } = ask_msg(1, &r, 0) else {
            unreachable!()
        };
        assert_eq!(sending.unwrap().fields[0].value, "me@x.test");
    }

    #[test]
    fn the_popup_question_says_what_was_learned() {
        let RelayMsg::ConfirmAsk { reason, .. } = ask_msg(1, &req(), 0) else {
            unreachable!()
        };
        assert_eq!(reason, "submit");
        let mut r = req();
        r.learned = Some("last time it sent POST /stories".into());
        let RelayMsg::ConfirmAsk { reason, .. } = ask_msg(1, &r, 0) else {
            unreachable!()
        };
        assert_eq!(reason, "submit · last time it sent POST /stories");
    }

    struct Failing;
    #[async_trait]
    impl Confirm for Failing {
        async fn confirm(&self, _: &ConfirmRequest) -> Result<Decision> {
            Err(Error::Other("no dialog".into()))
        }
    }

    /// A dialog that timed out unanswered.
    struct Unanswered;
    #[async_trait]
    impl Confirm for Unanswered {
        async fn confirm(&self, _: &ConfirmRequest) -> Result<Decision> {
            Err(bagent_guard::unanswered(Duration::from_secs(1)))
        }
    }

    struct Always(Decision);
    #[async_trait]
    impl Confirm for Always {
        async fn confirm(&self, _: &ConfirmRequest) -> Result<Decision> {
            Ok(self.0)
        }
    }

    /// A dialog nobody answers; records being dropped (the real one is then killed).
    #[derive(Default)]
    struct Waiting(Arc<AtomicBool>);
    struct SetOnDrop(Arc<AtomicBool>);
    impl Drop for SetOnDrop {
        fn drop(&mut self) {
            self.0.store(true, Ordering::SeqCst);
        }
    }
    #[async_trait]
    impl Confirm for Waiting {
        async fn confirm(&self, _: &ConfirmRequest) -> Result<Decision> {
            let _guard = SetOnDrop(self.0.clone());
            std::future::pending().await
        }
    }

    fn hub(fallbacks: Vec<Arc<dyn Confirm>>) -> Arc<ConfirmHub> {
        ConfirmHub::new(Duration::from_secs(5), fallbacks)
    }

    fn ask(h: &Arc<ConfirmHub>) -> tokio::task::JoinHandle<Decision> {
        let h = h.clone();
        tokio::spawn(async move { h.confirm(&req()).await.unwrap() })
    }

    fn ask_err(h: &Arc<ConfirmHub>) -> tokio::task::JoinHandle<Error> {
        let h = h.clone();
        tokio::spawn(async move { h.confirm(&req()).await.unwrap_err() })
    }

    #[tokio::test]
    async fn the_first_answer_wins_and_the_rest_are_withdrawn() {
        let dialog = Waiting::default();
        let killed = dialog.0.clone();
        let h = hub(vec![Arc::new(dialog)]);
        h.set_native_dialog(true);
        let (mut dash, mut mcp) = (h.subscribe(), h.subscribe());
        let asked = ask(&h);
        let (a, b) = (dash.recv().await.unwrap(), mcp.recv().await.unwrap());
        assert_eq!(a.id, b.id);
        assert_eq!(a.req.reason, "submit");
        assert!(!a.is_withdrawn());

        assert!(a.respond(Decision::Approve));
        assert_eq!(asked.await.unwrap(), Decision::Approve);
        tokio::time::timeout(Duration::from_secs(1), b.withdrawn())
            .await
            .unwrap();
        assert!(b.is_withdrawn() && a.is_withdrawn());
        assert!(killed.load(Ordering::SeqCst), "the dialog was not dropped");
        // A late answer from the other channel changes nothing.
        assert!(!b.respond(Decision::Deny));
    }

    #[tokio::test]
    async fn with_someone_listening_the_dialog_is_not_shown_by_default() {
        let dialog = Waiting::default();
        let asked_dialog = dialog.0.clone();
        let h = hub(vec![Arc::new(dialog)]);
        let mut dash = h.subscribe();
        let asked = ask(&h);
        let t = dash.recv().await.unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(t.respond(Decision::Approve));
        assert_eq!(asked.await.unwrap(), Decision::Approve);
        assert!(
            !asked_dialog.load(Ordering::SeqCst),
            "the native dialog was opened next to a listener"
        );
    }

    #[tokio::test]
    async fn with_nobody_listening_the_dialog_still_asks() {
        let h = hub(vec![Arc::new(Always(Decision::Approve))]);
        assert_eq!(ask(&h).await.unwrap(), Decision::Approve);
    }

    #[tokio::test]
    async fn a_listener_for_other_questions_does_not_hold_off_the_dialog() {
        // Another agent's session listens only for its own questions: this one goes to the
        // dialog at once instead of waiting for an answer that never comes.
        let h = hub(vec![Arc::new(Always(Decision::Approve))]);
        let mut other = h.subscribe_where(|r| r.task_id == "act:mcp-s9-1");
        let asked = tokio::time::timeout(Duration::from_secs(1), ask(&h));
        assert_eq!(asked.await.unwrap().unwrap(), Decision::Approve);
        assert!(other.try_recv().is_err(), "not its question");
    }

    #[tokio::test]
    async fn a_dialog_answer_withdraws_the_tickets() {
        let h = hub(vec![Arc::new(Failing), Arc::new(Always(Decision::Deny))]);
        h.set_native_dialog(true);
        let mut dash = h.subscribe();
        let asked = ask(&h);
        let t = dash.recv().await.unwrap();
        assert_eq!(asked.await.unwrap(), Decision::Deny);
        assert!(t.is_withdrawn());
        assert!(!t.respond(Decision::Approve));
    }

    #[tokio::test]
    async fn human_answers_are_timed_and_timeouts_are_not() {
        let path = crate::testkit::temp_dir("confirm-answers").join("answers.jsonl");
        let h = ConfirmHub::new(Duration::from_millis(200), vec![]);
        h.log_answers(path.clone());
        let mut dash = h.subscribe();
        let asked = ask(&h);
        dash.recv().await.unwrap().respond(Decision::Deny);
        assert_eq!(asked.await.unwrap(), Decision::Deny);
        let asked = ask_err(&h);
        let _unanswered = dash.recv().await.unwrap();
        let e = asked.await.unwrap();
        assert_eq!(e.code(), Some(Code::ApprovalTimeout), "{e}");
        let lines: Vec<crate::overview::AnswerLine> = std::fs::read_to_string(&path)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert!(!lines[0].approved && lines[0].answer_ms < 200);
    }

    #[tokio::test]
    async fn the_timeout_is_unanswered_not_denied() {
        let h = ConfirmHub::new(Duration::from_millis(50), vec![Arc::new(Failing)]);
        let mut dash = h.subscribe();
        let asked = ask_err(&h);
        let t = dash.recv().await.unwrap();
        let e = asked.await.unwrap();
        assert!(e.to_string().starts_with("approval_timeout: "), "{e}");
        assert!(t.is_withdrawn());
    }

    #[tokio::test]
    async fn nobody_to_ask_refuses_at_once() {
        let h = hub(vec![Arc::new(Failing)]);
        let e = ask_err(&h).await.unwrap();
        assert_eq!(e.code(), Some(Code::ApprovalTimeout), "{e}");
        // A subscriber that went away does not count.
        drop(h.subscribe());
        let e = ask_err(&h).await.unwrap();
        assert_eq!(e.code(), Some(Code::ApprovalTimeout), "{e}");
    }

    #[tokio::test]
    async fn an_unanswered_dialog_asks_no_one_else() {
        let h = hub(vec![
            Arc::new(Unanswered),
            Arc::new(Always(Decision::Approve)),
        ]);
        let e = ask_err(&h).await.unwrap();
        assert_eq!(e.code(), Some(Code::ApprovalTimeout), "{e}");
    }

    #[tokio::test]
    async fn a_cancelled_ask_is_withdrawn() {
        // M6: a cancelled run's prompt stayed queued and could still be approved.
        let h = hub(vec![Arc::new(Failing)]);
        let mut dash = h.subscribe();
        let asked = ask(&h);
        let t = dash.recv().await.unwrap();
        asked.abort();
        let _ = asked.await;
        assert!(t.is_withdrawn());
        assert!(!t.respond(Decision::Approve));
    }

    #[test]
    fn profile_keys_are_listed_once() {
        assert_eq!(
            profile_keys(&req().action),
            ["{{profile.email}}", "{{profile.name}}"]
        );
    }

    #[tokio::test]
    async fn the_popup_is_asked_and_its_answer_counts() {
        let relay = Arc::new(ExtRelay::new(RelayConfig::default()));
        let (ours, theirs) = tokio::io::duplex(1 << 16);
        let (r, w) = tokio::io::split(theirs);
        let serving = relay.clone();
        tokio::spawn(async move { serving.serve(r, w).await });
        let (r, mut w) = tokio::io::split(ours);
        let mut lines = BufReader::new(r).lines();
        let mut recv = async || -> Value {
            loop {
                let l = tokio::time::timeout(Duration::from_secs(5), lines.next_line())
                    .await
                    .unwrap()
                    .unwrap()
                    .unwrap();
                let v: Value = serde_json::from_str(&l).unwrap();
                if v["type"] != "ping" {
                    return v;
                }
            }
        };
        w.write_all(b"{\"type\":\"hello\",\"ext_version\":\"0.2.0\"}\n")
            .await
            .unwrap();
        assert_eq!(recv().await["type"], "welcome");

        let dialog = Waiting::default();
        let killed = dialog.0.clone();
        let h = hub(vec![Arc::new(dialog)]);
        h.set_popup(relay.clone());
        let mut dash = h.subscribe();
        let asked = ask(&h);
        let t = dash.recv().await.unwrap();
        let m = recv().await;
        assert_eq!(m["type"], "confirm_ask", "{m}");
        assert_eq!(m["id"], t.id);
        assert_eq!(m["summary"], "click \"Submit\" ");
        assert_eq!(m["keys"], json!(["{{profile.email}}", "{{profile.name}}"]));
        assert_eq!(m["expires_at"], t.expires_at);

        // An answer to another id approves nothing.
        let other = format!(
            "{{\"type\":\"confirm_answer\",\"id\":{},\"approve\":true}}\n",
            t.id + 7
        );
        w.write_all(other.as_bytes()).await.unwrap();
        let yes = format!(
            "{{\"type\":\"confirm_answer\",\"id\":{},\"approve\":true}}\n",
            t.id
        );
        w.write_all(yes.as_bytes()).await.unwrap();
        assert_eq!(asked.await.unwrap(), Decision::Approve);
        assert!(t.is_withdrawn());
        // The popup could answer, so the native dialog was never opened.
        assert!(!killed.load(Ordering::SeqCst));
        assert_eq!(recv().await, json!({"type": "confirm_cancel", "id": t.id}));

        // Answered on the dashboard: the popup's copy is cancelled.
        let asked = ask(&h);
        let t = dash.recv().await.unwrap();
        assert_eq!(recv().await["type"], "confirm_ask");
        assert!(t.respond(Decision::Deny));
        assert_eq!(asked.await.unwrap(), Decision::Deny);
        assert_eq!(recv().await, json!({"type": "confirm_cancel", "id": t.id}));
    }

    #[tokio::test]
    async fn the_popups_always_allow_reaches_the_guard_that_asked() {
        let relay = Arc::new(ExtRelay::new(RelayConfig::default()));
        let (ours, theirs) = tokio::io::duplex(1 << 16);
        let (r, w) = tokio::io::split(theirs);
        let serving = relay.clone();
        tokio::spawn(async move { serving.serve(r, w).await });
        let (r, mut w) = tokio::io::split(ours);
        let mut lines = BufReader::new(r).lines();
        w.write_all(b"{\"type\":\"hello\",\"ext_version\":\"0.2.0\"}\n")
            .await
            .unwrap();
        let h = hub(vec![]);
        h.set_popup(relay.clone());
        let memory = Arc::new(bagent_guard::EffectsMemory::in_memory());
        let page = Arc::new(crate::testkit::FakeBrowser::new("https://shop.test/form"));
        let g = bagent_guard::Guard::new(h.clone())
            .effects(memory.clone())
            .wrap(page, "t");
        let submit = bagent_core::Action::Click {
            target: bagent_core::Ref(2).into(),
        };
        let acting = tokio::spawn(async move {
            let first = bagent_core::Browser::act(&g, &submit).await.is_ok();
            (first, bagent_core::Browser::act(&g, &submit).await.is_ok())
        });
        let id = loop {
            let l = tokio::time::timeout(Duration::from_secs(5), lines.next_line())
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            let v: Value = serde_json::from_str(&l).unwrap();
            if v["type"] == "confirm_ask" {
                break v["id"].as_u64().unwrap();
            }
        };
        let yes = format!(
            "{{\"type\":\"confirm_answer\",\"id\":{id},\"approve\":true,\"remember\":\"allow\"}}\n"
        );
        w.write_all(yes.as_bytes()).await.unwrap();
        // The second click is not asked: nobody answers it, and it still runs.
        assert_eq!(acting.await.unwrap(), (true, true));
        let l = memory.list();
        assert_eq!(l.len(), 1);
        assert_eq!(l[0].learned.user, Some(Remember::Allow));
    }
}
