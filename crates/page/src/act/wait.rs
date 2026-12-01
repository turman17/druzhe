//! Navigation and waits on the top-level frame.

use std::time::Duration;

use bagent_cdp::{CdpTransport, Event};
use bagent_core::{Error, Result};
use serde_json::json;
use tokio::sync::broadcast;
use tokio::time::{Instant, sleep, timeout};

use super::evaluate;

/// Upper bound for a navigation or load to finish.
pub const NAV_TIMEOUT: Duration = Duration::from_secs(30);
/// How long after an action a navigation may still start and count as caused by it.
const SETTLE_WINDOW: Duration = Duration::from_millis(150);
/// Network quiet period that counts as idle.
const IDLE_QUIET: Duration = Duration::from_millis(500);
const POLL: Duration = Duration::from_millis(50);

/// Id and loader of the top-level frame.
pub async fn top_frame(cdp: &dyn CdpTransport, top: Option<&str>) -> Result<(String, String)> {
    let t = cdp.send(top, "Page.getFrameTree", json!({})).await?;
    let f = &t["frameTree"]["frame"];
    Ok((
        f["id"].as_str().unwrap_or_default().to_string(),
        f["loaderId"].as_str().unwrap_or_default().to_string(),
    ))
}

fn is_load(e: &Event, top: Option<&str>) -> bool {
    e.session_id.as_deref() == top && e.method == "Page.loadEventFired"
}

/// What a wait on the event stream saw.
enum Seen {
    Event,
    /// The receiver fell behind and dropped events; the caller must poll page state instead.
    Lagged,
    Timeout,
}

/// Waits up to `limit` for an event matching `pred`. Unlike `bagent_cdp::wait_for_event`, a
/// lagged receiver is reported, since the event waited for may be among the dropped ones.
async fn next_event(
    events: &mut broadcast::Receiver<Event>,
    limit: Duration,
    pred: impl Fn(&Event) -> bool,
) -> Result<Seen> {
    let deadline = Instant::now() + limit;
    loop {
        match timeout(
            deadline.saturating_duration_since(Instant::now()),
            events.recv(),
        )
        .await
        {
            Err(_) => return Ok(Seen::Timeout),
            Ok(Ok(e)) if pred(&e) => return Ok(Seen::Event),
            Ok(Ok(_)) => {}
            Ok(Err(broadcast::error::RecvError::Lagged(_))) => return Ok(Seen::Lagged),
            Ok(Err(broadcast::error::RecvError::Closed)) => {
                return Err(Error::Transport("connection closed".into()));
            }
        }
    }
}

/// Polls until the top frame shows the document of `loader` and it has finished loading.
async fn wait_loader(
    cdp: &dyn CdpTransport,
    top: Option<&str>,
    loader: &str,
    limit: Duration,
) -> Result<()> {
    let deadline = Instant::now() + limit;
    loop {
        if let Ok((_, l)) = top_frame(cdp, top).await
            && l == loader
        {
            let left = deadline.saturating_duration_since(Instant::now());
            return wait_load(cdp, top, left).await;
        }
        if Instant::now() >= deadline {
            return Err(Error::Timeout("page did not load".into()));
        }
        sleep(POLL).await;
    }
}

/// Navigates the top frame and waits for its load event (not for same-document navigations).
pub async fn navigate(cdp: &dyn CdpTransport, top: Option<&str>, url: &str) -> Result<()> {
    let started = Instant::now();
    let mut events = cdp.events();
    let r = cdp
        .send(top, "Page.navigate", json!({ "url": url }))
        .await?;
    if let Some(err) = r["errorText"].as_str().filter(|e| !e.is_empty()) {
        return Err(Error::Other(format!("navigation to {url} failed: {err}")));
    }
    let Some(loader) = r["loaderId"].as_str() else {
        return Ok(());
    };
    let timed_out = || {
        Error::Timeout(format!(
            "{url} did not finish loading in {}s",
            NAV_TIMEOUT.as_secs()
        ))
    };
    match next_event(&mut events, NAV_TIMEOUT, |e| is_load(e, top)).await? {
        Seen::Event => Ok(()),
        Seen::Lagged => {
            let left = NAV_TIMEOUT.saturating_sub(started.elapsed());
            wait_loader(cdp, top, loader, left)
                .await
                .map_err(|_| timed_out())
        }
        Seen::Timeout => Err(timed_out()),
    }
}

/// Waits until the top document's `readyState` is `complete`.
pub async fn wait_load(cdp: &dyn CdpTransport, top: Option<&str>, limit: Duration) -> Result<()> {
    let deadline = Instant::now() + limit;
    loop {
        // Evaluation fails while a navigation swaps documents; keep polling.
        if let Ok(v) = evaluate(cdp, top, None, "document.readyState").await
            && v == "complete"
        {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(Error::Timeout(format!(
                "page did not finish loading in {}s",
                limit.as_secs()
            )));
        }
        sleep(POLL).await;
    }
}

/// Waits for the load to complete and then for no network requests in flight (counted from
/// the call on) for a quiet period.
pub async fn wait_idle(cdp: &dyn CdpTransport, top: Option<&str>, limit: Duration) -> Result<()> {
    let deadline = Instant::now() + limit;
    let mut events = cdp.events();
    cdp.send(top, "Network.enable", json!({})).await?;
    wait_load(cdp, top, limit).await?;
    let mut inflight: i64 = 0;
    let mut quiet_since = Instant::now();
    loop {
        let now = Instant::now();
        if inflight == 0 && now >= quiet_since + IDLE_QUIET {
            return Ok(());
        }
        if now >= deadline {
            return Err(Error::Timeout(format!(
                "network did not go idle in {}s ({inflight} requests in flight)",
                limit.as_secs()
            )));
        }
        let wake = if inflight == 0 {
            (quiet_since + IDLE_QUIET).min(deadline)
        } else {
            deadline
        };
        match timeout(wake - now, events.recv()).await {
            Err(_) => {}
            Ok(Err(broadcast::error::RecvError::Lagged(_))) => {
                // Dropped request events make the count unreliable: start over from now.
                inflight = 0;
                quiet_since = Instant::now();
            }
            Ok(Err(broadcast::error::RecvError::Closed)) => {
                return Err(Error::Transport("connection closed".into()));
            }
            Ok(Ok(e)) if e.session_id.as_deref() == top => {
                match e.method.as_str() {
                    "Network.requestWillBeSent" => inflight += 1,
                    "Network.loadingFinished" | "Network.loadingFailed" => {
                        inflight = (inflight - 1).max(0)
                    }
                    _ => continue,
                }
                quiet_since = Instant::now();
            }
            Ok(Ok(_)) => {}
        }
    }
}

/// After an input action: if the top frame starts navigating within a short window, waits for
/// that navigation to stop loading. `events` must be subscribed before the action ran. When
/// events were dropped, polls the document's `readyState` instead.
pub async fn settle(
    cdp: &dyn CdpTransport,
    events: &mut broadcast::Receiver<Event>,
    top: Option<&str>,
    frame_id: &str,
) -> Result<()> {
    let started = next_event(events, SETTLE_WINDOW, |e| {
        e.session_id.as_deref() == top
            && matches!(
                e.method.as_str(),
                "Page.frameRequestedNavigation"
                    | "Page.frameStartedNavigating"
                    | "Page.frameStartedLoading"
            )
            && e.params["frameId"].as_str() == Some(frame_id)
    })
    .await?;
    let seen = match started {
        Seen::Timeout => return Ok(()),
        Seen::Lagged => Seen::Lagged,
        Seen::Event => {
            next_event(events, NAV_TIMEOUT, |e| {
                is_load(e, top)
                    || (e.session_id.as_deref() == top
                        && e.method == "Page.frameStoppedLoading"
                        && e.params["frameId"].as_str() == Some(frame_id))
            })
            .await?
        }
    };
    let timed_out = || {
        Error::Timeout(format!(
            "navigation did not finish in {}s",
            NAV_TIMEOUT.as_secs()
        ))
    };
    match seen {
        Seen::Event => Ok(()),
        Seen::Lagged => wait_load(cdp, top, NAV_TIMEOUT)
            .await
            .map_err(|_| timed_out()),
        Seen::Timeout => Err(timed_out()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::act::fake::Fake;
    use serde_json::Value;

    fn ev(method: &str, params: Value) -> Event {
        Event {
            session_id: Some("T".into()),
            method: method.into(),
            params,
        }
    }

    #[tokio::test]
    async fn navigate_reports_net_errors() {
        let f = Fake::new(|_, _, _| {
            Ok(json!({"frameId": "F", "errorText": "net::ERR_NAME_NOT_RESOLVED"}))
        });
        let e = navigate(&f, Some("T"), "https://nope.invalid/")
            .await
            .unwrap_err();
        assert!(e.to_string().contains("ERR_NAME_NOT_RESOLVED"));
    }

    #[tokio::test]
    async fn same_document_navigation_does_not_wait() {
        let f = Fake::new(|_, _, _| Ok(json!({"frameId": "F"})));
        navigate(&f, Some("T"), "#a").await.unwrap();
    }

    #[tokio::test]
    async fn navigate_waits_for_top_load_event() {
        let f = std::sync::Arc::new(Fake::new(|_, _, _| {
            Ok(json!({"frameId": "F", "loaderId": "L"}))
        }));
        let tx = f.events.clone();
        tokio::spawn(async move {
            sleep(Duration::from_millis(20)).await;
            let mut other = ev("Page.loadEventFired", json!({}));
            other.session_id = Some("X".into());
            tx.send(other).unwrap();
            tx.send(ev("Page.loadEventFired", json!({}))).unwrap();
        });
        navigate(f.as_ref(), Some("T"), "https://a.test/")
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn settle_returns_quickly_without_navigation() {
        let f = Fake::new(|_, _, _| Ok(json!({})));
        let mut rx = f.events.subscribe();
        let t = Instant::now();
        settle(&f, &mut rx, Some("T"), "F").await.unwrap();
        assert!(t.elapsed() < Duration::from_millis(400));
    }

    #[tokio::test]
    async fn settle_waits_for_started_navigation() {
        let f = Fake::new(|_, _, _| Ok(json!({})));
        let mut rx = f.events.subscribe();
        f.events
            .send(ev("Page.frameRequestedNavigation", json!({"frameId": "F"})))
            .unwrap();
        f.events
            .send(ev("Page.frameStoppedLoading", json!({"frameId": "F"})))
            .unwrap();
        settle(&f, &mut rx, Some("T"), "F").await.unwrap();
        assert!(rx.try_recv().is_err());
    }

    #[tokio::test]
    async fn idle_counts_requests() {
        let f = std::sync::Arc::new(Fake::new(|_, m, _| match m {
            "Runtime.evaluate" => Ok(json!({"result": {"value": "complete"}})),
            _ => Ok(json!({})),
        }));
        let tx = f.events.clone();
        tokio::spawn(async move {
            sleep(Duration::from_millis(100)).await;
            tx.send(ev("Network.requestWillBeSent", json!({}))).unwrap();
            sleep(Duration::from_millis(700)).await;
            tx.send(ev("Network.loadingFinished", json!({}))).unwrap();
        });
        let t = Instant::now();
        wait_idle(f.as_ref(), Some("T"), Duration::from_secs(5))
            .await
            .unwrap();
        assert!(
            t.elapsed() >= Duration::from_millis(1200),
            "{:?}",
            t.elapsed()
        );
    }

    /// Floods `tx` past the fake's channel capacity so receivers lag.
    fn flood(tx: &broadcast::Sender<Event>) {
        for _ in 0..100 {
            tx.send(ev("Network.dataReceived", json!({}))).unwrap();
        }
    }

    #[tokio::test]
    async fn navigate_polls_the_new_document_when_the_load_event_was_dropped() {
        let polls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let n = polls.clone();
        let f = std::sync::Arc::new(Fake::new(move |_, m, _| match m {
            "Page.navigate" => Ok(json!({"frameId": "F", "loaderId": "L2"})),
            "Page.getFrameTree" => {
                Ok(json!({"frameTree": {"frame": {"id": "F", "loaderId": "L2"}}}))
            }
            "Runtime.evaluate" => {
                n.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                Ok(json!({"result": {"value": "complete"}}))
            }
            _ => Ok(json!({})),
        }));
        let tx = f.events.clone();
        tokio::spawn(async move {
            sleep(Duration::from_millis(20)).await;
            flood(&tx);
        });
        timeout(
            Duration::from_secs(3),
            navigate(f.as_ref(), Some("T"), "https://a.test/"),
        )
        .await
        .expect("navigate resyncs instead of waiting out the timeout")
        .unwrap();
        assert!(polls.load(std::sync::atomic::Ordering::SeqCst) > 0);
    }

    #[tokio::test]
    async fn settle_polls_ready_state_when_events_were_dropped() {
        let polls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let n = polls.clone();
        let f = Fake::new(move |_, m, _| match m {
            "Runtime.evaluate" => {
                let i = n.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                Ok(json!({"result": {"value": if i < 3 { "loading" } else { "complete" }}}))
            }
            _ => Ok(json!({})),
        });
        let mut rx = f.events.subscribe();
        flood(&f.events);
        settle(&f, &mut rx, Some("T"), "F").await.unwrap();
        assert_eq!(polls.load(std::sync::atomic::Ordering::SeqCst), 4);
    }

    #[tokio::test]
    async fn sessionless_root_matches_sessionless_load_events() {
        let f = std::sync::Arc::new(Fake::new(|_, _, _| {
            Ok(json!({"frameId": "F", "loaderId": "L"}))
        }));
        let tx = f.events.clone();
        tokio::spawn(async move {
            sleep(Duration::from_millis(20)).await;
            tx.send(ev("Page.loadEventFired", json!({}))).unwrap();
            let mut root = ev("Page.loadEventFired", json!({}));
            root.session_id = None;
            tx.send(root).unwrap();
        });
        timeout(
            Duration::from_secs(3),
            navigate(f.as_ref(), None, "https://a.test/"),
        )
        .await
        .expect("the root load event matches")
        .unwrap();
    }
}
