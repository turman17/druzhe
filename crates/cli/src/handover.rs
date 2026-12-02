//! Handing a human check (a CAPTCHA) to the user. Druzhe never solves one: it tells the user on
//! every channel (the extension's popup and toast, the dashboard, a system notification when
//! no extension is linked), waits until the page stops showing the check, then clears it.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bagent_core::relay::RelayMsg;
use bagent_core::{Browser, SnapshotOpts};
use bagent_guard::{AuditLog, ToolTiming, detect_captcha};
use bagent_relay::ExtRelay;
use serde::Serialize;
use serde_json::Value;
use tokio::sync::broadcast;

use crate::lock;

/// How long the user has to solve a check by default.
pub const HANDOVER_TIMEOUT: Duration = Duration::from_secs(300);

/// How often the page is checked while the user solves it.
const POLL: Duration = Duration::from_millis(1500);

/// Longest `message` a caller's reason may set; the rest is cut.
const MAX_MESSAGE: usize = 160;

/// The system notification: fixed text, never anything from the page.
const NOTIFY_TITLE: &str = "Druzhe needs you";
const NOTIFY_BODY: &str = "Solve the check in Chrome. Druzhe continues by itself.";

/// What the user is asked to do: the relay's `Attention`, and the dashboard's
/// `GET /api/attention` and `attention` / `attention_resolved` events.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Item {
    pub id: u64,
    /// `captcha`, or `check` for another human check the host asked for.
    pub kind: String,
    /// The page's host, e.g. `www.example.com`.
    pub site: String,
    pub message: String,
    /// The extension's tab id (none in direct mode).
    pub tab_id: Option<i64>,
}

/// The open handover, and where it is announced.
pub struct Attention {
    relay: Arc<ExtRelay>,
    audit: Arc<AuditLog>,
    current: Mutex<Option<Item>>,
    events: broadcast::Sender<(&'static str, Value)>,
    next: AtomicU64,
    poll: Mutex<Duration>,
    /// Runs `<program> <title> <body>` instead of the platform's notifier (tests).
    notifier: Mutex<Option<PathBuf>>,
}

impl Attention {
    pub fn new(relay: Arc<ExtRelay>, audit: Arc<AuditLog>) -> Self {
        Self {
            relay,
            audit,
            current: Mutex::default(),
            events: broadcast::channel(16).0,
            next: AtomicU64::new(1),
            poll: Mutex::new(POLL),
            notifier: Mutex::default(),
        }
    }

    /// The open handover, if any.
    pub fn current(&self) -> Option<Item> {
        lock(&self.current).clone()
    }

    /// `attention` and `attention_resolved` events, each with its `Item` as JSON.
    pub fn subscribe(&self) -> broadcast::Receiver<(&'static str, Value)> {
        self.events.subscribe()
    }

    /// Replaces the system notifier with `program`, called as `<program> <title> <body>`.
    pub fn set_notifier(&self, program: PathBuf) {
        *lock(&self.notifier) = Some(program);
    }

    #[cfg(test)]
    pub(crate) fn set_poll(&self, every: Duration) {
        *lock(&self.poll) = every;
    }

    /// Asks the user to solve the check on `page` (tab `tab_id`) and waits up to `timeout`.
    /// True once the captcha is gone or, for a check with no captcha (`captcha` false), once
    /// the page has moved on to another URL. `task_id` groups the audit lines.
    pub async fn wait(
        &self,
        page: &dyn Browser,
        tab_id: Option<i64>,
        captcha: bool,
        reason: Option<&str>,
        task_id: &str,
        timeout: Duration,
    ) -> bool {
        let start = page.url().await.unwrap_or_default();
        let site = site(&start);
        let message = match reason.map(str::trim).filter(|r| !r.is_empty()) {
            Some(r) => r.chars().take(MAX_MESSAGE).collect(),
            None => format!("Solve the check on {site}. Druzhe continues by itself."),
        };
        let item = Item {
            id: self.next.fetch_add(1, Ordering::SeqCst),
            kind: if captcha { "captcha" } else { "check" }.into(),
            site,
            message,
            tab_id,
        };
        self.raise(&item);
        self.timing(task_id, "handover", Duration::ZERO, None);
        let began = Instant::now();
        let every = *lock(&self.poll);
        let solved = tokio::time::timeout(timeout, async {
            loop {
                tokio::time::sleep(every).await;
                if passed(page, &start, captcha).await {
                    return;
                }
            }
        })
        .await
        .is_ok();
        self.resolve(&item);
        let (tool, error) = if solved {
            ("handover_done", None)
        } else {
            ("handover_timeout", Some("not solved in time".to_string()))
        };
        self.timing(task_id, tool, began.elapsed(), error);
        solved
    }

    fn raise(&self, item: &Item) {
        *lock(&self.current) = Some(item.clone());
        let _ = self.events.send(("attention", to_json(item)));
        self.relay.attention(RelayMsg::Attention {
            id: item.id,
            kind: item.kind.clone(),
            tab_id: item.tab_id,
            site: item.site.clone(),
            message: item.message.clone(),
        });
        // The extension shows its own toast; without one, the system's.
        if !self.relay.is_connected() {
            self.notify();
        }
    }

    fn resolve(&self, item: &Item) {
        {
            let mut cur = lock(&self.current);
            if cur.as_ref().is_some_and(|c| c.id == item.id) {
                *cur = None;
            }
        }
        self.relay.attention_clear(item.id);
        let _ = self.events.send(("attention_resolved", to_json(item)));
    }

    fn notify(&self) {
        let mut cmd = match lock(&self.notifier).clone() {
            // Unit tests never pop up a real notification.
            None if cfg!(test) => return,
            Some(p) => {
                let mut c = tokio::process::Command::new(p);
                c.args([NOTIFY_TITLE, NOTIFY_BODY]);
                c
            }
            None if cfg!(target_os = "macos") => {
                let mut c = tokio::process::Command::new("osascript");
                c.args([
                    "-e",
                    &format!(
                        "display notification \"{NOTIFY_BODY}\" with title \"{NOTIFY_TITLE}\""
                    ),
                ]);
                c
            }
            None => {
                let mut c = tokio::process::Command::new("notify-send");
                c.args([NOTIFY_TITLE, NOTIFY_BODY]);
                c
            }
        };
        cmd.stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        tokio::spawn(async move {
            if let Err(e) = cmd.status().await {
                tracing::warn!("system notification: {e}");
            }
        });
    }

    fn timing(&self, task_id: &str, tool: &str, took: Duration, error: Option<String>) {
        let t = ToolTiming {
            ts_ms: crate::now_ms(),
            task_id: task_id.into(),
            tool: tool.into(),
            duration_ms: took.as_millis() as u64,
            error,
        };
        if let Err(e) = self.audit.record_timing(&t) {
            tracing::warn!("handover line not written: {e}");
        }
    }
}

fn to_json(item: &Item) -> Value {
    serde_json::to_value(item).unwrap_or_default()
}

/// The host of `url`, or the URL itself when it has none.
fn site(url: &str) -> String {
    reqwest::Url::parse(url)
        .ok()
        .and_then(|u| u.host_str().map(String::from))
        .unwrap_or_else(|| url.to_string())
}

/// A failed snapshot (the page navigating) is not a pass; the next poll looks again.
async fn passed(page: &dyn Browser, start: &str, captcha: bool) -> bool {
    if captcha {
        matches!(page.snapshot(&SnapshotOpts::default()).await,
            Ok(s) if detect_captcha(&s).is_none())
    } else {
        matches!(page.url().await, Ok(u) if u != start)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testkit::{FakeBrowser, audit_lines, temp_dir};
    use bagent_relay::RelayConfig;
    use std::sync::atomic::AtomicBool;

    fn attention(name: &str) -> (Arc<Attention>, PathBuf) {
        let audit = temp_dir(name).join("audit.jsonl");
        let relay = Arc::new(ExtRelay::new(RelayConfig::default()));
        let a = Attention::new(relay, Arc::new(AuditLog::open(&audit).unwrap()));
        a.set_poll(Duration::from_millis(10));
        (Arc::new(a), audit)
    }

    fn captcha_page() -> Arc<FakeBrowser> {
        let p = Arc::new(FakeBrowser::new("https://www.shop.test/login?next=1"));
        p.captcha.store(true, Ordering::SeqCst);
        p
    }

    #[tokio::test]
    async fn clears_when_the_page_stops_showing_the_captcha() {
        let (a, audit) = attention("handover-solved");
        // No extension linked: the system notifier runs.
        let dir = temp_dir("handover-notify");
        let out = dir.join("notified");
        let stub = dir.join("notify.sh");
        std::fs::write(
            &stub,
            format!(
                "#!/bin/sh\necho \"$1|$2\" > \"$0.tmp\" && mv \"$0.tmp\" {}\n",
                out.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&stub, std::os::unix::fs::PermissionsExt::from_mode(0o755))
            .unwrap();
        a.set_notifier(stub);
        let mut events = a.subscribe();
        let page = captcha_page();
        let (a2, p2) = (a.clone(), page.clone());
        let waiting = tokio::spawn(async move {
            a2.wait(
                p2.as_ref(),
                Some(7),
                true,
                None,
                "act:mcp-1",
                HANDOVER_TIMEOUT,
            )
            .await
        });

        let (name, raised) = events.recv().await.unwrap();
        assert_eq!(name, "attention");
        assert_eq!(
            raised,
            serde_json::json!({"id": 1, "kind": "captcha", "site": "www.shop.test",
                "message": "Solve the check on www.shop.test. Druzhe continues by itself.",
                "tab_id": 7})
        );
        assert_eq!(a.current().map(|i| i.id), Some(1));
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(
            !waiting.is_finished(),
            "solved while the captcha still shows"
        );

        page.captcha.store(false, Ordering::SeqCst);
        assert!(waiting.await.unwrap());
        let (name, resolved) = events.recv().await.unwrap();
        assert_eq!((name, resolved), ("attention_resolved", raised));
        assert_eq!(a.current(), None);
        let tools: Vec<_> = audit_lines(&audit)
            .iter()
            .map(|l| l["tool"].as_str().unwrap().to_string())
            .collect();
        assert_eq!(tools, ["handover", "handover_done"]);
        for _ in 0..200 {
            if out.exists() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let said = std::fs::read_to_string(&out).unwrap();
        assert_eq!(said.trim(), format!("{NOTIFY_TITLE}|{NOTIFY_BODY}"));
    }

    #[tokio::test]
    async fn times_out_and_clears() {
        let (a, audit) = attention("handover-timeout");
        // A notifier that cannot run only logs.
        a.set_notifier("/nonexistent/bagent-notify".into());
        let page = captcha_page();
        let solved = a
            .wait(
                page.as_ref(),
                None,
                true,
                Some("  Enter the code we texted you  "),
                "t",
                Duration::from_millis(60),
            )
            .await;
        assert!(!solved);
        assert_eq!(a.current(), None);
        let lines = audit_lines(&audit);
        assert_eq!(lines[1]["tool"], "handover_timeout");
        assert_eq!(lines[1]["error"], "not solved in time");
    }

    #[tokio::test]
    async fn a_check_without_a_captcha_passes_when_the_page_moves_on() {
        let (a, _) = attention("handover-check");
        a.set_notifier("/nonexistent/bagent-notify".into());
        let page = Arc::new(FakeBrowser::new("https://bank.test/2fa"));
        let mut events = a.subscribe();
        let p2 = page.clone();
        let a2 = a.clone();
        let done = Arc::new(AtomicBool::new(false));
        let d2 = done.clone();
        let waiting = tokio::spawn(async move {
            let r = a2
                .wait(
                    p2.as_ref(),
                    None,
                    false,
                    Some("Enter the code"),
                    "t",
                    HANDOVER_TIMEOUT,
                )
                .await;
            d2.store(true, Ordering::SeqCst);
            r
        });
        let (_, raised) = events.recv().await.unwrap();
        assert_eq!(
            (raised["kind"].as_str(), raised["message"].as_str()),
            (Some("check"), Some("Enter the code"))
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(!done.load(Ordering::SeqCst));
        *lock(&page.url) = "https://bank.test/home".into();
        assert!(waiting.await.unwrap());
    }

    #[tokio::test]
    async fn the_extension_gets_attention_and_clear() {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
        let (a, _) = attention("handover-relay");
        a.set_notifier("/nonexistent/bagent-notify".into());
        let (ours, theirs) = tokio::io::duplex(1 << 16);
        let (r, w) = tokio::io::split(theirs);
        let relay = a.relay.clone();
        tokio::spawn(async move { relay.serve(r, w).await });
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

        let page = captcha_page();
        let p2 = page.clone();
        let a2 = a.clone();
        let waiting = tokio::spawn(async move {
            a2.wait(p2.as_ref(), Some(4), true, None, "t", HANDOVER_TIMEOUT)
                .await
        });
        let m = recv().await;
        assert_eq!(
            (m["type"].as_str(), m["tab_id"].as_i64(), m["site"].as_str()),
            (Some("attention"), Some(4), Some("www.shop.test"))
        );
        page.captcha.store(false, Ordering::SeqCst);
        assert!(waiting.await.unwrap());
        assert_eq!(
            recv().await,
            serde_json::json!({"type": "attention_clear", "id": m["id"]})
        );
    }
}
