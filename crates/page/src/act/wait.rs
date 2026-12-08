//! Navigation and waits on the top-level frame.

use std::collections::HashMap;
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

/// Waits for a tab just opened on a URL to leave its initial `about:blank`, finish loading
/// and go quiet on the network, so the first read sees the page. Best effort: the tab is open
/// either way.
pub async fn wait_opened(cdp: &dyn CdpTransport, top: Option<&str>) {
    let deadline = Instant::now() + NAV_TIMEOUT;
    let ready = "location.href !== 'about:blank' && document.readyState === 'complete'";
    loop {
        if let Ok(v) = evaluate(cdp, top, None, ready).await
            && v == true
        {
            break;
        }
        if Instant::now() >= deadline {
            return;
        }
        sleep(POLL).await;
    }
    let _ = wait_idle(cdp, top, IDLE_CAP).await;
}

/// Resolves once the document has gone `DOM_QUIET_MS` without a change (nodes, attributes or
/// text), or after `DOM_QUIET_CAP_MS` on a page that never stops.
const DOM_QUIET_JS: &str = r#"new Promise((done) => {
    const quiet = 150, cap = 600, start = performance.now();
    let last = start;
    const seen = new MutationObserver(() => { last = performance.now(); });
    seen.observe(document, { subtree: true, childList: true, attributes: true, characterData: true });
    const check = () => {
        const now = performance.now();
        if (now - last >= quiet || now - start >= cap) { seen.disconnect(); done(); }
        else setTimeout(check, 25);
    };
    setTimeout(check, quiet);
})"#;

/// After an action: waits for the page to stop changing (a menu that opens a moment after a
/// key, suggestions that arrive), so the next snapshot sees them. At most 600 ms. Best effort.
pub async fn dom_quiet(cdp: &dyn CdpTransport, top: Option<&str>) {
    let _ = cdp
        .send(
            top,
            "Runtime.evaluate",
            json!({"expression": DOM_QUIET_JS, "awaitPromise": true, "returnByValue": true}),
        )
        .await;
}

/// Longest `wait idle` waits before it continues anyway.
pub const IDLE_CAP: Duration = Duration::from_secs(3);
/// A request open this long is a long poll and stops counting.
const LONG_POLL: Duration = Duration::from_secs(2);
/// Hosts whose requests never count: analytics and ads that keep firing on real sites.
const ANALYTICS: &[&str] = &[
    "google-analytics.com",
    "googletagmanager.com",
    "doubleclick.net",
    "googlesyndication.com",
    "facebook.net",
    "connect.facebook.com",
    "segment.io",
    "segment.com",
    "mixpanel.com",
    "hotjar.com",
    "amplitude.com",
    "clarity.ms",
    "plausible.io",
    "sentry.io",
    "newrelic.com",
    "nr-data.net",
    "intercom.io",
];

/// Requests that never let a page go idle and that nothing waits on.
fn ignored(params: &serde_json::Value) -> bool {
    if matches!(
        params["type"].as_str(),
        Some("WebSocket" | "EventSource" | "Ping" | "CSPViolationReport")
    ) {
        return true;
    }
    let url = params["request"]["url"].as_str().unwrap_or_default();
    let host = url
        .split("://")
        .nth(1)
        .and_then(|r| r.split(['/', '?', '#']).next())
        .map(|h| h.rsplit_once('@').map_or(h, |(_, h)| h))
        .map(|h| h.split(':').next().unwrap_or(h))
        .unwrap_or_default();
    ANALYTICS
        .iter()
        .any(|a| host == *a || host.ends_with(&format!(".{a}")))
}

/// Waits for the load to complete and then for a quiet network (no counted request in flight,
/// counted from the call on, for a short period). Streams, beacons, analytics and long polls
/// do not count. Never fails on a busy page: after `limit` it continues and says so.
pub async fn wait_idle(
    cdp: &dyn CdpTransport,
    top: Option<&str>,
    limit: Duration,
) -> Result<Option<String>> {
    let r = idle(cdp, top, limit).await;
    // Network events stay off between actions (a busy page would flood the link).
    let _ = cdp.send(top, "Network.disable", json!({})).await;
    r
}

/// [`wait_idle`] with network events on.
async fn idle(
    cdp: &dyn CdpTransport,
    top: Option<&str>,
    limit: Duration,
) -> Result<Option<String>> {
    let deadline = Instant::now() + limit;
    let mut events = cdp.events();
    cdp.send(top, "Network.enable", json!({})).await?;
    if wait_load(cdp, top, limit).await.is_err() {
        return Ok(Some("page still loading; continued".into()));
    }
    // Counted requests in flight, by id, with when they started.
    let mut open: HashMap<String, Instant> = HashMap::new();
    let mut quiet_since = Instant::now();
    loop {
        let now = Instant::now();
        // A request that turned into a long poll ends the busy spell when it crosses over.
        let mut busy_until = None;
        for started in open.values() {
            let poll = *started + LONG_POLL;
            if poll > now {
                busy_until = Some(busy_until.map_or(poll, |b: Instant| b.min(poll)));
            } else {
                quiet_since = quiet_since.max(poll);
            }
        }
        if busy_until.is_none() && now >= quiet_since + IDLE_QUIET {
            return Ok(None);
        }
        if now >= deadline {
            return Ok(Some(format!(
                "network still busy after {}s; continued",
                limit.as_secs()
            )));
        }
        let wake = busy_until.unwrap_or(quiet_since + IDLE_QUIET).min(deadline);
        match timeout(wake - now, events.recv()).await {
            Err(_) => {}
            Ok(Err(broadcast::error::RecvError::Lagged(_))) => {
                // Dropped request events make the count unreliable: start over from now.
                open.clear();
                quiet_since = Instant::now();
            }
            Ok(Err(broadcast::error::RecvError::Closed)) => {
                return Err(Error::Transport("connection closed".into()));
            }
            Ok(Ok(e)) if e.session_id.as_deref() == top => {
                let id = e.params["requestId"].as_str().unwrap_or_default();
                match e.method.as_str() {
                    "Network.requestWillBeSent" if !ignored(&e.params) => {
                        // A redirect keeps its id and its start.
                        open.entry(id.to_string()).or_insert_with(Instant::now);
                    }
                    "Network.loadingFinished" | "Network.loadingFailed" => {
                        // An unknown or long-poll request ending changes nothing.
                        match open.remove(id) {
                            Some(started) if started + LONG_POLL > Instant::now() => {}
                            _ => continue,
                        }
                    }
                    _ => continue,
                }
                quiet_since = Instant::now();
            }
            Ok(Ok(_)) => {}
        }
    }
}

/// Longest an action waits for the document it navigated to before it continues anyway.
pub const SETTLE_CAP: Duration = Duration::from_secs(5);

/// After an input action: if the top frame starts navigating within a short window, waits for
/// the new document's DOMContentLoaded (not its full load), up to `SETTLE_CAP`; past that it
/// continues and says so. `events` must be subscribed before the action ran, and `loader` is
/// the top frame's loader from then. A prerendered page activates already loaded and may fire
/// no load events, so a new loader past `loading` also ends the wait. When events were dropped,
/// polls the document's `readyState` instead.
pub async fn settle(
    cdp: &dyn CdpTransport,
    events: &mut broadcast::Receiver<Event>,
    top: Option<&str>,
    frame_id: &str,
    loader: &str,
) -> Result<Option<String>> {
    let seen = match navigation_started(events, top, frame_id).await? {
        Seen::Timeout => return Ok(None),
        Seen::Lagged => Seen::Lagged,
        Seen::Event => {
            let loaded = next_event(events, SETTLE_CAP, |e| {
                e.session_id.as_deref() == top
                    && (matches!(
                        e.method.as_str(),
                        "Page.domContentEventFired" | "Page.loadEventFired"
                    ) || (e.method == "Page.frameStoppedLoading"
                        && e.params["frameId"].as_str() == Some(frame_id)))
            });
            tokio::select! {
                seen = loaded => seen?,
                true = new_document_ready(cdp, top, loader, SETTLE_CAP) => Seen::Event,
            }
        }
    };
    let ready = match seen {
        Seen::Event => true,
        Seen::Lagged => wait_ready(cdp, top, SETTLE_CAP).await,
        Seen::Timeout => false,
    };
    Ok((!ready).then(|| {
        format!(
            "page still loading after {}s; continued",
            SETTLE_CAP.as_secs()
        )
    }))
}

/// Whether the top frame starts navigating within `SETTLE_WINDOW` of the action, or of the
/// last fetch/XHR it started finishing: a page that asks its server first ("create the draft")
/// navigates only after the answer. A request open past `LONG_POLL` stops counting, and the
/// whole wait ends by `SETTLE_CAP`.
async fn navigation_started(
    events: &mut broadcast::Receiver<Event>,
    top: Option<&str>,
    frame_id: &str,
) -> Result<Seen> {
    let start = Instant::now();
    let cap = start + SETTLE_CAP;
    let mut until = start + SETTLE_WINDOW;
    let mut open: HashMap<String, Instant> = HashMap::new();
    loop {
        let now = Instant::now();
        open.retain(|_, started| *started + LONG_POLL > now);
        let end = match open.values().map(|s| *s + LONG_POLL).min() {
            Some(poll) => poll.min(cap),
            None => until.min(cap),
        };
        if now >= end {
            if open.is_empty() || now >= cap {
                return Ok(Seen::Timeout);
            }
            continue;
        }
        let e = match timeout(end - now, events.recv()).await {
            Err(_) => continue,
            Ok(Ok(e)) => e,
            Ok(Err(broadcast::error::RecvError::Lagged(_))) => return Ok(Seen::Lagged),
            Ok(Err(broadcast::error::RecvError::Closed)) => {
                return Err(Error::Transport("connection closed".into()));
            }
        };
        if e.session_id.as_deref() != top {
            continue;
        }
        let id = e.params["requestId"].as_str().unwrap_or_default();
        match e.method.as_str() {
            "Page.frameRequestedNavigation"
            | "Page.frameStartedNavigating"
            | "Page.frameStartedLoading"
                if e.params["frameId"].as_str() == Some(frame_id) =>
            {
                return Ok(Seen::Event);
            }
            // Only requests sent while the window is open belong to the action.
            "Network.requestWillBeSent"
                if Instant::now() < until
                    && matches!(e.params["type"].as_str(), Some("Fetch" | "XHR"))
                    && !ignored(&e.params) =>
            {
                open.entry(id.to_string()).or_insert_with(Instant::now);
            }
            "Network.loadingFinished" | "Network.loadingFailed" => {
                let ended = open.remove(id).is_some();
                if ended && open.is_empty() {
                    until = Instant::now() + SETTLE_WINDOW;
                }
            }
            _ => {}
        }
    }
}

/// Polls until the top frame shows a document other than `loader`'s that is past `loading`;
/// false if it does not within `limit`.
async fn new_document_ready(
    cdp: &dyn CdpTransport,
    top: Option<&str>,
    loader: &str,
    limit: Duration,
) -> bool {
    let deadline = Instant::now() + limit;
    loop {
        if let Ok((_, l)) = top_frame(cdp, top).await
            && !l.is_empty()
            && l != loader
            && let Ok(v) = evaluate(cdp, top, None, "document.readyState").await
            && (v == "interactive" || v == "complete")
        {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        sleep(POLL).await;
    }
}

/// Polls until the top document is past `loading`; false if it is not within `limit`.
async fn wait_ready(cdp: &dyn CdpTransport, top: Option<&str>, limit: Duration) -> bool {
    let deadline = Instant::now() + limit;
    loop {
        // Evaluation fails while a navigation swaps documents; keep polling.
        if let Ok(v) = evaluate(cdp, top, None, "document.readyState").await
            && (v == "interactive" || v == "complete")
        {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        sleep(POLL).await;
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
        assert_eq!(
            settle(&f, &mut rx, Some("T"), "F", "L").await.unwrap(),
            None
        );
        assert!(t.elapsed() < Duration::from_millis(400));
    }

    #[tokio::test]
    async fn settle_stops_at_dom_content_loaded() {
        let f = Fake::new(|_, _, _| Ok(json!({})));
        let mut rx = f.events.subscribe();
        f.events
            .send(ev("Page.frameStartedLoading", json!({"frameId": "F"})))
            .unwrap();
        f.events
            .send(ev("Page.domContentEventFired", json!({})))
            .unwrap();
        let t = Instant::now();
        assert_eq!(
            settle(&f, &mut rx, Some("T"), "F", "L").await.unwrap(),
            None
        );
        assert!(t.elapsed() < Duration::from_millis(400));
    }

    #[tokio::test]
    async fn settle_ends_when_an_activated_document_is_already_loaded() {
        // A prerender activation commits a loaded document and fires no load events.
        let f = Fake::new(|_, m, _| match m {
            "Page.getFrameTree" => {
                Ok(json!({"frameTree": {"frame": {"id": "F", "loaderId": "L2"}}}))
            }
            "Runtime.evaluate" => Ok(json!({"result": {"value": "complete"}})),
            _ => Ok(json!({})),
        });
        let mut rx = f.events.subscribe();
        f.events
            .send(ev("Page.frameStartedNavigating", json!({"frameId": "F"})))
            .unwrap();
        let t = Instant::now();
        assert_eq!(
            settle(&f, &mut rx, Some("T"), "F", "L").await.unwrap(),
            None
        );
        assert!(
            t.elapsed() < Duration::from_millis(400),
            "{:?}",
            t.elapsed()
        );
    }

    #[tokio::test(start_paused = true)]
    async fn settle_continues_with_a_note_after_5s() {
        let f = Fake::new(|_, _, _| Ok(json!({})));
        let mut rx = f.events.subscribe();
        f.events
            .send(ev("Page.frameStartedLoading", json!({"frameId": "F"})))
            .unwrap();
        let t = Instant::now();
        let note = settle(&f, &mut rx, Some("T"), "F", "L").await.unwrap();
        assert!(note.unwrap().contains("still loading"));
        assert!(t.elapsed() >= SETTLE_CAP && t.elapsed() < SETTLE_CAP + Duration::from_secs(1));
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
        assert_eq!(
            settle(&f, &mut rx, Some("T"), "F", "L").await.unwrap(),
            None
        );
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
            tx.send(request("1", "Fetch", "https://a.test/data"))
                .unwrap();
            sleep(Duration::from_millis(700)).await;
            tx.send(ev("Network.loadingFinished", json!({"requestId": "1"})))
                .unwrap();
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

    fn loaded() -> std::sync::Arc<Fake> {
        std::sync::Arc::new(Fake::new(|_, m, _| match m {
            "Runtime.evaluate" => Ok(json!({"result": {"value": "complete"}})),
            _ => Ok(json!({})),
        }))
    }

    fn request(id: &str, kind: &str, url: &str) -> Event {
        ev(
            "Network.requestWillBeSent",
            json!({"requestId": id, "type": kind, "request": {"url": url}}),
        )
    }

    #[tokio::test]
    async fn idle_ignores_streams_beacons_and_analytics() {
        let f = loaded();
        let tx = f.events.clone();
        tokio::spawn(async move {
            sleep(Duration::from_millis(50)).await;
            tx.send(request("1", "EventSource", "https://a.test/events"))
                .unwrap();
            tx.send(request("2", "WebSocket", "wss://a.test/live"))
                .unwrap();
            tx.send(request("3", "Ping", "https://a.test/beacon"))
                .unwrap();
            tx.send(request(
                "4",
                "Fetch",
                "https://www.google-analytics.com/g/collect?v=2",
            ))
            .unwrap();
        });
        let t = Instant::now();
        let note = wait_idle(f.as_ref(), Some("T"), IDLE_CAP).await.unwrap();
        assert_eq!(note, None);
        assert!(
            t.elapsed() < Duration::from_millis(1000),
            "{:?}",
            t.elapsed()
        );
    }

    #[tokio::test]
    async fn idle_stops_counting_a_long_poll_after_2s() {
        let f = loaded();
        let tx = f.events.clone();
        tokio::spawn(async move {
            sleep(Duration::from_millis(50)).await;
            tx.send(request("1", "XHR", "https://a.test/poll")).unwrap();
        });
        let t = Instant::now();
        let note = wait_idle(f.as_ref(), Some("T"), IDLE_CAP).await.unwrap();
        assert_eq!(note, None);
        let took = t.elapsed();
        assert!(took >= Duration::from_millis(2400), "{took:?}");
        assert!(took < IDLE_CAP, "{took:?}");
    }

    #[tokio::test]
    async fn idle_continues_with_a_note_when_the_network_stays_busy() {
        let f = loaded();
        let tx = f.events.clone();
        tokio::spawn(async move {
            for i in 0.. {
                let id = i.to_string();
                if tx
                    .send(request(&id, "Fetch", "https://a.test/tick"))
                    .is_err()
                {
                    return;
                }
                sleep(Duration::from_millis(100)).await;
                let _ = tx.send(ev("Network.loadingFinished", json!({"requestId": id})));
            }
        });
        let t = Instant::now();
        let note = wait_idle(f.as_ref(), Some("T"), IDLE_CAP).await.unwrap();
        assert!(note.unwrap().contains("network still busy"));
        let took = t.elapsed();
        assert!(
            took >= IDLE_CAP && took < Duration::from_millis(3500),
            "{took:?}"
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
                Ok(json!({"result": {"value": if i < 3 { "loading" } else { "interactive" }}}))
            }
            _ => Ok(json!({})),
        });
        let mut rx = f.events.subscribe();
        flood(&f.events);
        assert_eq!(
            settle(&f, &mut rx, Some("T"), "F", "L").await.unwrap(),
            None
        );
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
