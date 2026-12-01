//! Navigation and waits on the top-level frame.

use std::time::Duration;

use bagent_cdp::{CdpTransport, Event, wait_for_event};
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
pub async fn top_frame(cdp: &dyn CdpTransport, top: &str) -> Result<(String, String)> {
    let t = cdp.send(Some(top), "Page.getFrameTree", json!({})).await?;
    let f = &t["frameTree"]["frame"];
    Ok((
        f["id"].as_str().unwrap_or_default().to_string(),
        f["loaderId"].as_str().unwrap_or_default().to_string(),
    ))
}

fn is_load(e: &Event, top: &str) -> bool {
    e.session_id.as_deref() == Some(top) && e.method == "Page.loadEventFired"
}

/// Navigates the top frame and waits for its load event (not for same-document navigations).
pub async fn navigate(cdp: &dyn CdpTransport, top: &str, url: &str) -> Result<()> {
    let mut events = cdp.events();
    let r = cdp
        .send(Some(top), "Page.navigate", json!({ "url": url }))
        .await?;
    if let Some(err) = r["errorText"].as_str().filter(|e| !e.is_empty()) {
        return Err(Error::Other(format!("navigation to {url} failed: {err}")));
    }
    if r["loaderId"].as_str().is_none() {
        return Ok(());
    }
    wait_for_event(&mut events, NAV_TIMEOUT, |e| is_load(e, top))
        .await
        .map(|_| ())
        .map_err(|_| {
            Error::Timeout(format!(
                "{url} did not finish loading in {}s",
                NAV_TIMEOUT.as_secs()
            ))
        })
}

/// Waits until the top document's `readyState` is `complete`.
pub async fn wait_load(cdp: &dyn CdpTransport, top: &str, limit: Duration) -> Result<()> {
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
pub async fn wait_idle(cdp: &dyn CdpTransport, top: &str, limit: Duration) -> Result<()> {
    let deadline = Instant::now() + limit;
    let mut events = cdp.events();
    cdp.send(Some(top), "Network.enable", json!({})).await?;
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
            Ok(Err(broadcast::error::RecvError::Lagged(_))) => {}
            Ok(Err(broadcast::error::RecvError::Closed)) => {
                return Err(Error::Transport("connection closed".into()));
            }
            Ok(Ok(e)) if e.session_id.as_deref() == Some(top) => {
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
/// that navigation to stop loading. `events` must be subscribed before the action ran.
pub async fn settle(
    events: &mut broadcast::Receiver<Event>,
    top: &str,
    frame_id: &str,
) -> Result<()> {
    let started = wait_for_event(events, SETTLE_WINDOW, |e| {
        e.session_id.as_deref() == Some(top)
            && matches!(
                e.method.as_str(),
                "Page.frameRequestedNavigation"
                    | "Page.frameStartedNavigating"
                    | "Page.frameStartedLoading"
            )
            && e.params["frameId"].as_str() == Some(frame_id)
    })
    .await;
    if started.is_err() {
        return Ok(());
    }
    wait_for_event(events, NAV_TIMEOUT, |e| {
        is_load(e, top)
            || (e.session_id.as_deref() == Some(top)
                && e.method == "Page.frameStoppedLoading"
                && e.params["frameId"].as_str() == Some(frame_id))
    })
    .await
    .map(|_| ())
    .map_err(|_| {
        Error::Timeout(format!(
            "navigation did not finish in {}s",
            NAV_TIMEOUT.as_secs()
        ))
    })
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
        let e = navigate(&f, "T", "https://nope.invalid/")
            .await
            .unwrap_err();
        assert!(e.to_string().contains("ERR_NAME_NOT_RESOLVED"));
    }

    #[tokio::test]
    async fn same_document_navigation_does_not_wait() {
        let f = Fake::new(|_, _, _| Ok(json!({"frameId": "F"})));
        navigate(&f, "T", "#a").await.unwrap();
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
        navigate(f.as_ref(), "T", "https://a.test/").await.unwrap();
    }

    #[tokio::test]
    async fn settle_returns_quickly_without_navigation() {
        let f = Fake::new(|_, _, _| Ok(json!({})));
        let mut rx = f.events.subscribe();
        let t = Instant::now();
        settle(&mut rx, "T", "F").await.unwrap();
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
        settle(&mut rx, "T", "F").await.unwrap();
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
        wait_idle(f.as_ref(), "T", Duration::from_secs(5))
            .await
            .unwrap();
        assert!(
            t.elapsed() >= Duration::from_millis(1200),
            "{:?}",
            t.elapsed()
        );
    }
}
