//! Holds what a click sends (ADR 0014). With `Fetch` interception on for the act, reads go
//! out at once and the first request that may change data waits for the user: approved, it
//! and the act's later ones continue; denied (or never answered), they fail with
//! `BlockedByClient`, so nothing reaches the site.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use bagent_cdp::{CdpTransport, Event};
use bagent_core::{Decision, Error, Hold, Result, Sending};
use futures_util::future::BoxFuture;
use serde_json::{Value, json};
use tokio::sync::{broadcast, watch};

/// A paused request: its session and request id.
type Paused = (Option<String>, String);

#[derive(Default)]
struct State {
    /// Requests that may change data, paused and not answered yet.
    held: Vec<Paused>,
    /// The user's answer, once asked.
    verdict: Option<Decision>,
    /// What the user was asked about, e.g. `POST https://a.test/publish`.
    asked: Option<String>,
    /// Asking failed; the requests were failed like a deny.
    error: Option<Error>,
}

fn lock(s: &Mutex<State>) -> MutexGuard<'_, State> {
    s.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Questions opened so far and whether one is open, for the act to wait on.
#[derive(Debug, Clone, Copy, Default)]
struct Asks {
    open: bool,
    count: u32,
}

/// What the user decided about the data the act sent.
#[derive(Debug)]
pub enum Held {
    /// Nothing that changes data was sent, so nobody was asked.
    NotAsked,
    Approved(String),
    Denied(String),
}

/// Request interception for one act. Dropped before [`Holding::finish`] (the act's future
/// was dropped), it still answers what it holds and turns interception off.
pub struct Holding {
    cdp: Arc<dyn CdpTransport>,
    sessions: Vec<Option<String>>,
    state: Arc<Mutex<State>>,
    asks: watch::Sender<Asks>,
    done: bool,
}

/// Requests that never change data, sent without asking.
fn is_safe(params: &Value) -> bool {
    let method = params["request"]["method"].as_str().unwrap_or_default();
    matches!(
        method.to_ascii_uppercase().as_str(),
        "GET" | "HEAD" | "OPTIONS"
    ) || params["resourceType"] == "Ping"
}

/// Answers every held request once the user decided, or all of them (failing the ones no one
/// approved) with `all`. Each leaves `held` only after it was answered, so a drop midway
/// leaves the rest for the cleanup.
async fn flush(cdp: &dyn CdpTransport, state: &Mutex<State>, all: bool) {
    loop {
        let (next, go) = {
            let s = lock(state);
            if s.verdict.is_none() && !all {
                return;
            }
            (
                s.held.first().cloned(),
                s.verdict == Some(Decision::Approve),
            )
        };
        let Some(p) = next else { return };
        answer(cdp, &p, go).await;
        lock(state).held.retain(|h| *h != p);
    }
}

async fn answer(cdp: &dyn CdpTransport, (session, id): &Paused, go: bool) {
    let (method, params) = if go {
        ("Fetch.continueRequest", json!({ "requestId": id }))
    } else {
        (
            "Fetch.failRequest",
            json!({ "requestId": id, "errorReason": "BlockedByClient" }),
        )
    };
    // The request may be gone (its frame navigated away): nothing to answer then.
    let _ = cdp.send(session.as_deref(), method, params).await;
}

async fn disable(cdp: &dyn CdpTransport, sessions: &[Option<String>]) {
    for s in sessions {
        let _ = cdp.send(s.as_deref(), "Fetch.disable", json!({})).await;
    }
}

impl Holding {
    /// Intercepts requests of `sessions` (the page and its iframes) at the request stage.
    pub async fn start(cdp: Arc<dyn CdpTransport>, sessions: Vec<Option<String>>) -> Result<Self> {
        let mut h = Self {
            cdp,
            sessions: Vec::new(),
            state: Arc::default(),
            asks: watch::Sender::new(Asks::default()),
            done: false,
        };
        let patterns = json!({"patterns": [{"urlPattern": "*", "requestStage": "Request"}]});
        for s in sessions {
            h.cdp
                .send(s.as_deref(), "Fetch.enable", patterns.clone())
                .await?;
            // Pushed once on, so a later failure (and the drop) turns it off again.
            h.sessions.push(s);
        }
        Ok(h)
    }

    /// For the act to wait while a question is open.
    pub fn quiet(&self) -> Quiet {
        Quiet {
            rx: self.asks.subscribe(),
            seen: 0,
        }
    }

    /// Runs `work` while answering paused requests, asking `hold` about the first one that
    /// may change data. `events` must be subscribed before `work` starts.
    pub async fn run<F: Future>(
        &self,
        hold: &dyn Hold,
        events: &mut broadcast::Receiver<Event>,
        work: F,
    ) -> F::Output {
        tokio::select! {
            biased;
            r = work => r,
            () = self.serve(hold, events) => unreachable!("serve runs until dropped"),
        }
    }

    async fn serve(&self, hold: &dyn Hold, events: &mut broadcast::Receiver<Event>) {
        let mut asking: Option<BoxFuture<'_, Result<Decision>>> = None;
        loop {
            tokio::select! {
                d = async { asking.as_mut().expect("guarded by the if").await }, if asking.is_some() => {
                    asking = None;
                    self.decided(d).await;
                }
                e = events.recv() => match e {
                    Ok(e) => {
                        if let Some(s) = self.paused(&e).await {
                            asking = Some(Box::pin(async move { hold.approve(&s).await }));
                        }
                    }
                    // A missed pause stays paused until `finish`, which fails it.
                    Err(broadcast::error::RecvError::Lagged(_)) => {}
                    Err(broadcast::error::RecvError::Closed) => std::future::pending().await,
                },
            }
        }
    }

    /// Continues a safe request, or holds one that may change data; what it sends when it is
    /// the first, which the user is asked about.
    async fn paused(&self, e: &Event) -> Option<Sending> {
        if e.method != "Fetch.requestPaused" || !self.sessions.contains(&e.session_id) {
            return None;
        }
        let id = e.params["requestId"].as_str()?.to_string();
        let p = (e.session_id.clone(), id);
        if is_safe(&e.params) {
            answer(self.cdp.as_ref(), &p, true).await;
            return None;
        }
        let method = e.params["request"]["method"]
            .as_str()
            .unwrap_or_default()
            .to_ascii_uppercase();
        let url = e.params["request"]["url"]
            .as_str()
            .unwrap_or_default()
            .to_string();
        let first = {
            let mut s = lock(&self.state);
            s.held.push(p);
            let first = s.asked.is_none();
            if first {
                s.asked = Some(format!("{method} {url}"));
            }
            first
        };
        if first {
            self.asks.send_modify(|a| {
                a.open = true;
                a.count += 1;
            });
            return Some(
                super::sending::read(self.cdp.as_ref(), e.session_id.as_deref(), &e.params).await,
            );
        }
        flush(self.cdp.as_ref(), &self.state, false).await;
        None
    }

    async fn decided(&self, d: Result<Decision>) {
        {
            let mut s = lock(&self.state);
            s.verdict = Some(match d {
                Ok(d) => d,
                Err(e) => {
                    s.error = Some(e);
                    Decision::Deny
                }
            });
        }
        flush(self.cdp.as_ref(), &self.state, false).await;
        self.asks.send_modify(|a| a.open = false);
    }

    /// Fails requests paused after the act (no one approved them), turns interception off,
    /// and says what the user decided. An error when asking failed.
    pub async fn finish(mut self, events: &mut broadcast::Receiver<Event>) -> Result<Held> {
        loop {
            let e = match events.try_recv() {
                Ok(e) => e,
                Err(broadcast::error::TryRecvError::Lagged(_)) => continue,
                Err(_) => break,
            };
            if e.method != "Fetch.requestPaused" || !self.sessions.contains(&e.session_id) {
                continue;
            }
            let Some(id) = e.params["requestId"].as_str() else {
                continue;
            };
            let p = (e.session_id.clone(), id.to_string());
            if is_safe(&e.params) {
                answer(self.cdp.as_ref(), &p, true).await;
            } else {
                lock(&self.state).held.push(p);
            }
        }
        flush(self.cdp.as_ref(), &self.state, true).await;
        disable(self.cdp.as_ref(), &self.sessions).await;
        self.done = true;
        let mut s = lock(&self.state);
        if let Some(e) = s.error.take() {
            return Err(e);
        }
        let asked = s.asked.take().unwrap_or_default();
        Ok(match s.verdict {
            None => Held::NotAsked,
            Some(Decision::Approve) => Held::Approved(asked),
            Some(Decision::Deny) => Held::Denied(asked),
        })
    }
}

impl Drop for Holding {
    fn drop(&mut self) {
        if self.done {
            return;
        }
        let (cdp, state) = (self.cdp.clone(), self.state.clone());
        let sessions = std::mem::take(&mut self.sessions);
        if let Ok(rt) = tokio::runtime::Handle::try_current() {
            rt.spawn(async move {
                flush(cdp.as_ref(), &state, true).await;
                disable(cdp.as_ref(), &sessions).await;
            });
        }
    }
}

/// Waits out open questions for an act.
pub struct Quiet {
    rx: watch::Receiver<Asks>,
    seen: u32,
}

impl Quiet {
    /// Waits until no question is open; true when one opened since the last call.
    pub async fn wait(&mut self) -> bool {
        let count = match self.rx.wait_for(|a| !a.open).await {
            Ok(a) => a.count,
            Err(_) => return false,
        };
        let new = count != self.seen;
        self.seen = count;
        new
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::act::fake::Fake;
    use async_trait::async_trait;
    use std::time::Duration;
    use tokio::time::sleep;

    /// Answers with `d` after `delay`, counting the questions.
    struct Answer(Decision, Duration, Mutex<Vec<String>>);

    #[async_trait]
    impl Hold for Answer {
        async fn approve(&self, s: &Sending) -> Result<Decision> {
            self.2
                .lock()
                .unwrap()
                .push(format!("{} {}", s.method, s.url));
            sleep(self.1).await;
            Ok(self.0)
        }
    }

    fn fake() -> Arc<Fake> {
        Arc::new(Fake::new(|_, _, _| Ok(json!({}))))
    }

    fn pause(f: &Fake, session: &str, id: &str, method: &str, kind: &str) {
        f.events
            .send(Event {
                session_id: Some(session.into()),
                method: "Fetch.requestPaused".into(),
                params: json!({
                    "requestId": id,
                    "request": {"method": method, "url": format!("https://a.test/{id}")},
                    "resourceType": kind,
                }),
            })
            .unwrap();
    }

    fn answered(f: &Fake, method: &str) -> Vec<String> {
        f.calls(method)
            .into_iter()
            .map(|(_, p)| p["requestId"].as_str().unwrap().to_string())
            .collect()
    }

    /// Runs a 50 ms act during which `script` pauses requests, then finishes.
    async fn act(f: &Arc<Fake>, hold: &Answer, script: impl FnOnce(&Fake)) -> Result<Held> {
        let mut events = f.events.subscribe();
        let h = Holding::start(f.clone(), vec![Some("T".into())])
            .await
            .unwrap();
        let mut quiet = h.quiet();
        script(f);
        h.run(hold, &mut events, async {
            sleep(Duration::from_millis(50)).await;
            quiet.wait().await;
        })
        .await;
        h.finish(&mut events).await
    }

    #[tokio::test]
    async fn reads_continue_without_asking() {
        let f = fake();
        let hold = Answer(Decision::Deny, Duration::ZERO, Mutex::default());
        let r = act(&f, &hold, |f| {
            pause(f, "T", "r1", "GET", "Fetch");
            pause(f, "T", "r2", "POST", "Ping");
            pause(f, "OTHER", "r3", "POST", "Fetch");
        })
        .await;
        assert!(matches!(r, Ok(Held::NotAsked)), "{r:?}");
        assert_eq!(answered(&f, "Fetch.continueRequest"), ["r1", "r2"]);
        assert!(hold.2.lock().unwrap().is_empty());
        assert_eq!(
            f.calls("Fetch.enable")[0].1["patterns"][0]["requestStage"],
            "Request"
        );
        assert_eq!(f.calls("Fetch.disable").len(), 1);
    }

    #[tokio::test]
    async fn a_deny_fails_the_held_request_and_later_ones() {
        let f = fake();
        let hold = Answer(Decision::Deny, Duration::from_millis(20), Mutex::default());
        let r = act(&f, &hold, |f| {
            pause(f, "T", "p1", "POST", "Fetch");
            pause(f, "T", "p2", "PUT", "XHR");
        })
        .await;
        assert!(
            matches!(&r, Ok(Held::Denied(a)) if a == "POST https://a.test/p1"),
            "{r:?}"
        );
        assert_eq!(answered(&f, "Fetch.failRequest"), ["p1", "p2"]);
        assert!(answered(&f, "Fetch.continueRequest").is_empty());
        assert_eq!(*hold.2.lock().unwrap(), ["POST https://a.test/p1"]);
        assert_eq!(
            f.calls("Fetch.failRequest")[0].1["errorReason"],
            "BlockedByClient"
        );
    }

    #[tokio::test]
    async fn an_approval_continues_them_and_the_act_waits_for_it() {
        let f = fake();
        // The answer comes after the act's own 50 ms: the act waits for it.
        let hold = Answer(
            Decision::Approve,
            Duration::from_millis(150),
            Mutex::default(),
        );
        let r = act(&f, &hold, |f| {
            pause(f, "T", "p1", "POST", "Fetch");
            pause(f, "T", "p2", "DELETE", "Fetch");
        })
        .await;
        assert!(matches!(r, Ok(Held::Approved(_))), "{r:?}");
        assert_eq!(answered(&f, "Fetch.continueRequest"), ["p1", "p2"]);
        assert_eq!(hold.2.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn a_request_paused_after_the_act_fails_unasked() {
        let f = fake();
        let hold = Answer(Decision::Approve, Duration::ZERO, Mutex::default());
        let mut events = f.events.subscribe();
        let h = Holding::start(f.clone(), vec![Some("T".into())])
            .await
            .unwrap();
        h.run(&hold, &mut events, async {}).await;
        pause(&f, "T", "late", "POST", "Fetch");
        let r = h.finish(&mut events).await;
        assert!(matches!(r, Ok(Held::NotAsked)), "{r:?}");
        assert_eq!(answered(&f, "Fetch.failRequest"), ["late"]);
    }

    #[tokio::test]
    async fn dropped_mid_question_fails_the_request_and_disables() {
        let f = fake();
        let hold = Answer(Decision::Approve, Duration::from_secs(60), Mutex::default());
        let mut events = f.events.subscribe();
        let h = Holding::start(f.clone(), vec![Some("T".into()), Some("S1".into())])
            .await
            .unwrap();
        let mut quiet = h.quiet();
        pause(&f, "S1", "p1", "POST", "Fetch");
        let run = h.run(&hold, &mut events, async {
            sleep(Duration::from_millis(10)).await;
            quiet.wait().await;
        });
        assert!(
            tokio::time::timeout(Duration::from_millis(100), run)
                .await
                .is_err()
        );
        drop(h);
        for _ in 0..100 {
            if f.calls("Fetch.disable").len() == 2 {
                break;
            }
            sleep(Duration::from_millis(5)).await;
        }
        assert_eq!(answered(&f, "Fetch.failRequest"), ["p1"]);
        assert_eq!(f.calls("Fetch.failRequest")[0].0.as_deref(), Some("S1"));
        assert!(answered(&f, "Fetch.continueRequest").is_empty());
        assert_eq!(f.calls("Fetch.disable").len(), 2);
    }
}
