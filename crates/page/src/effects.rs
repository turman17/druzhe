//! What an action was seen to do (for learned approvals): requests that change data on the
//! page's own site, read from `Network.requestWillBeSent` while the action ran. Never taken
//! from page text.

use bagent_cdp::Event;
use serde_json::Value;
use tokio::sync::broadcast;

/// Resource types that never count as the page changing data: beacons, media, code, styles.
const IGNORED_TYPES: &[&str] = &[
    "Ping",
    "Image",
    "Script",
    "Stylesheet",
    "Font",
    "Media",
    "CSPViolationReport",
    "Preflight",
];

/// Recorded when events were dropped: what the action did can't be told, so it counts as
/// sending data (an unseen request must never teach "only changes the page").
pub const UNSEEN: &str = "unknown (some requests were not seen)";

/// `POST /path` for a request that changes data on the requesting document's site, else
/// `None`. A form submit (a `Document` request) counts wherever it goes: its document is
/// the request itself.
pub fn mutation(params: &Value) -> Option<String> {
    let req = &params["request"];
    let method = req["method"].as_str()?.to_ascii_uppercase();
    if !matches!(method.as_str(), "POST" | "PUT" | "PATCH" | "DELETE") {
        return None;
    }
    let kind = params["type"].as_str().unwrap_or_default();
    if IGNORED_TYPES.contains(&kind) {
        return None;
    }
    let url = req["url"].as_str()?;
    let doc = params["documentURL"].as_str().unwrap_or_default();
    let (host, path) = split(url)?;
    if kind != "Document" && split(doc).is_none_or(|(h, _)| site(&h) != site(&host)) {
        return None;
    }
    Some(format!("{method} {path}"))
}

/// Runs `work` while collecting the mutations `sessions` (the page and its iframes) send,
/// then the ones already queued when it ends. `events` must be subscribed before `work`
/// starts.
pub async fn collect_while<F: Future>(
    events: &mut broadcast::Receiver<Event>,
    sessions: &[Option<String>],
    work: F,
) -> (F::Output, Vec<String>) {
    let mut out = Vec::new();
    let mut open = true;
    tokio::pin!(work);
    let r = loop {
        tokio::select! {
            biased;
            r = &mut work => break r,
            e = events.recv(), if open => open = take(e, sessions, &mut out),
        }
    };
    while open {
        open = take(
            events.try_recv().map_err(|e| match e {
                broadcast::error::TryRecvError::Lagged(n) => broadcast::error::RecvError::Lagged(n),
                _ => broadcast::error::RecvError::Closed,
            }),
            sessions,
            &mut out,
        );
    }
    (r, out)
}

/// Adds what one received event says to `out`; false once nothing more will arrive.
fn take(
    e: Result<Event, broadcast::error::RecvError>,
    sessions: &[Option<String>],
    out: &mut Vec<String>,
) -> bool {
    match e {
        Ok(e) => {
            if e.method == "Network.requestWillBeSent"
                && sessions.contains(&e.session_id)
                && let Some(m) = mutation(&e.params)
                && !out.contains(&m)
            {
                out.push(m);
            }
            true
        }
        Err(broadcast::error::RecvError::Lagged(_)) => {
            if !out.iter().any(|m| m == UNSEEN) {
                out.push(UNSEEN.into());
            }
            true
        }
        Err(broadcast::error::RecvError::Closed) => false,
    }
}

/// Lowercase host and path (no query or fragment) of an http(s) URL.
fn split(url: &str) -> Option<(String, String)> {
    let (scheme, rest) = url.split_once("://")?;
    if !matches!(scheme, "http" | "https") {
        return None;
    }
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let auth = &rest[..end];
    let auth = auth.rsplit('@').next().unwrap_or(auth);
    let host = match auth.strip_prefix('[') {
        Some(v6) => v6.split(']').next().unwrap_or(v6),
        None => auth.split(':').next().unwrap_or(auth),
    };
    let tail = &rest[end..];
    let path = tail.split(['?', '#']).next().unwrap_or_default();
    let path = if path.is_empty() { "/" } else { path };
    Some((host.to_ascii_lowercase(), path.to_string()))
}

/// The registrable domain, approximated: the last two labels, or three under a two-letter
/// country code with a generic second level (`shop.example.co.uk` -> `example.co.uk`). IP
/// addresses and single-label hosts are their own site.
pub fn site(host: &str) -> String {
    let host = host.trim_end_matches('.');
    if host.parse::<std::net::IpAddr>().is_ok() {
        return host.to_string();
    }
    let labels: Vec<&str> = host.split('.').collect();
    let n = labels.len();
    if n <= 2 {
        return host.to_string();
    }
    let generic = [
        "co", "com", "net", "org", "gov", "ac", "edu", "ne", "or", "go",
    ];
    let take = if labels[n - 1].len() == 2 && generic.contains(&labels[n - 2]) {
        3
    } else {
        2
    };
    labels[n - take.min(n)..].join(".")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn req(method: &str, url: &str, kind: &str, doc: &str) -> Value {
        json!({"request": {"method": method, "url": url}, "type": kind, "documentURL": doc})
    }

    #[test]
    fn data_changing_requests_to_the_same_site_count() {
        let doc = "https://write.example.com/editor/";
        let m = |method, url, kind| mutation(&req(method, url, kind, doc));
        assert_eq!(
            m(
                "POST",
                "https://write.example.com/editor/publish?x=1",
                "Fetch"
            )
            .as_deref(),
            Some("POST /editor/publish")
        );
        assert_eq!(
            m("put", "https://api.example.com/stories/1", "XHR").as_deref(),
            Some("PUT /stories/1")
        );
        assert_eq!(
            m("DELETE", "https://example.com", "Other").as_deref(),
            Some("DELETE /")
        );
        assert_eq!(m("GET", "https://example.com/x", "Fetch"), None);
        assert_eq!(m("HEAD", "https://example.com/x", "Fetch"), None);
    }

    #[test]
    fn beacons_media_and_other_sites_are_ignored() {
        let doc = "https://example.com/";
        let m = |url, kind| mutation(&req("POST", url, kind, doc));
        for kind in ["Ping", "Image", "Script", "Stylesheet", "Font", "Media"] {
            assert_eq!(m("https://example.com/log", kind), None, "{kind}");
        }
        assert_eq!(m("https://www.google-analytics.com/collect", "XHR"), None);
        assert_eq!(m("https://evil.test/x", "Fetch"), None);
        // A request with no known document can't be placed on a site.
        assert_eq!(
            mutation(&req("POST", "https://example.com/x", "Fetch", "")),
            None
        );
    }

    #[test]
    fn a_form_post_counts_wherever_it_goes() {
        // A navigation's document is the request itself.
        let p = req("POST", "https://pay.other.test/charge", "Document", "");
        assert_eq!(mutation(&p).as_deref(), Some("POST /charge"));
    }

    #[test]
    fn site_is_the_registrable_domain() {
        assert_eq!(site("a.b.example.com"), "example.com");
        assert_eq!(site("shop.example.co.uk"), "example.co.uk");
        assert_eq!(site("example.co.uk"), "example.co.uk");
        assert_eq!(site("localhost"), "localhost");
        assert_eq!(site("127.0.0.1"), "127.0.0.1");
        assert_eq!(site("x.io"), "x.io");
        assert_eq!(
            split("http://u:p@127.0.0.1:8080/a/b?q#f"),
            Some(("127.0.0.1".into(), "/a/b".into()))
        );
        assert_eq!(split("https://[::1]:9/"), Some(("::1".into(), "/".into())));
        assert_eq!(split("data:text/plain,x"), None);
    }

    #[tokio::test]
    async fn collect_reads_the_page_and_its_frames_and_flags_dropped_events() {
        let (tx, mut rx) = broadcast::channel(4);
        let ev = |s: &str, p: Value| Event {
            session_id: Some(s.into()),
            method: "Network.requestWillBeSent".into(),
            params: p,
        };
        let doc = "https://a.test/";
        tx.send(ev("T", req("POST", "https://a.test/save", "Fetch", doc)))
            .unwrap();
        tx.send(ev("T", req("POST", "https://a.test/save", "Fetch", doc)))
            .unwrap();
        tx.send(ev(
            "OTHER-TAB",
            req("POST", "https://a.test/x", "Fetch", doc),
        ))
        .unwrap();
        let sessions = [Some("T".to_string())];
        let (_, got) = collect_while(&mut rx, &sessions, async {}).await;
        assert_eq!(got, vec!["POST /save"]);

        // Sent while the work runs, too.
        let late = tx.clone();
        let (v, got) = collect_while(&mut rx, &sessions, async move {
            late.send(ev("T", req("PATCH", "https://a.test/p", "XHR", doc)))
                .unwrap();
            tokio::task::yield_now().await;
            7
        })
        .await;
        assert_eq!((v, got), (7, vec!["PATCH /p".to_string()]));

        for _ in 0..6 {
            tx.send(ev("T", req("GET", "https://a.test/", "Fetch", doc)))
                .unwrap();
        }
        let (_, got) = collect_while(&mut rx, &sessions, async {}).await;
        assert_eq!(got, vec![UNSEEN]);
    }
}
