//! Held clicks and key presses (ADR 0014) against a real Chrome on the editor fixture
//! (`fixtures/sites/editor`): the act runs at once and only the data it sends waits for the user.
//! Run: `CHROME_PATH=... cargo test -p bagent-page --test hold_chrome -- --ignored`.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use bagent_cdp::{CdpTransport, Chrome, WsTransport, find_chrome, wait_for_event};
use bagent_core::{Action, Browser, Decision, Error, Hold, Locator, Result, Sending};
use bagent_page::CdpBrowser;
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

const WAIT: Duration = Duration::from_secs(15);

fn sites() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/sites")
}

/// Serves `fixtures/sites` on 127.0.0.1; POSTs answer 200 `{}` and their paths are logged.
async fn serve(posts: Arc<Mutex<Vec<String>>>) -> u16 {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    tokio::spawn(async move {
        loop {
            let Ok((mut s, _)) = l.accept().await else {
                return;
            };
            let posts = posts.clone();
            tokio::spawn(async move {
                let mut buf = vec![0; 16384];
                let n = s.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let mut words = req.split_whitespace();
                let method = words.next().unwrap_or("GET");
                let path = words.next().unwrap_or("/");
                let file = path.split('?').next().unwrap().trim_start_matches('/');
                let (status, body) = if method == "POST" {
                    posts.lock().unwrap().push(file.to_string());
                    ("200 OK", b"{}".to_vec())
                } else {
                    match std::fs::read(sites().join(file)) {
                        Ok(b) if !file.contains("..") => ("200 OK", b),
                        _ => ("404 Not Found", b"not found".to_vec()),
                    }
                };
                // Styles must say so, or Chrome drops them (the cabin site's layout matters).
                let ctype = match file.rsplit('.').next() {
                    Some("css") => "text/css",
                    Some("js") => "text/javascript",
                    Some("woff2") => "font/woff2",
                    _ => "text/html; charset=utf-8",
                };
                let head = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: {ctype}\r\n\
                     Content-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = s.write_all(head.as_bytes()).await;
                let _ = s.write_all(&body).await;
            });
        }
    });
    port
}

/// Answers `d`, logging what it was asked about.
struct Answer(Decision, Mutex<Vec<Sending>>);

#[async_trait]
impl Hold for Answer {
    async fn approve(&self, s: &Sending) -> Result<Decision> {
        self.1.lock().unwrap().push(s.clone());
        Ok(self.0)
    }
}

struct Env {
    _chrome: Chrome,
    b: CdpBrowser,
    base: String,
    posts: Arc<Mutex<Vec<String>>>,
}

async fn open() -> Env {
    let posts = Arc::default();
    let base = format!("http://127.0.0.1:{}", serve(Arc::clone(&posts)).await);
    let bin = find_chrome().expect("no Chrome found; set CHROME_PATH");
    let chrome = Chrome::launch(&bin, true).await.unwrap();
    let t: Arc<dyn CdpTransport> = Arc::new(WsTransport::connect(chrome.ws_url()).await.unwrap());
    let mut events = t.events();
    t.send(
        None,
        "Target.setAutoAttach",
        json!({"autoAttach": true, "waitForDebuggerOnStart": false, "flatten": true}),
    )
    .await
    .unwrap();
    let attached = wait_for_event(&mut events, WAIT, |e| {
        e.method == "Target.attachedToTarget" && e.params["targetInfo"]["type"] == "page"
    })
    .await
    .unwrap();
    let session = attached.params["sessionId"].as_str().unwrap();
    let b = CdpBrowser::attach(t.clone(), Some(session)).await.unwrap();
    chrome.cover_if_asked().await.unwrap();
    Env {
        _chrome: chrome,
        b,
        base,
        posts,
    }
}

fn click(css: &str) -> Action {
    Action::Click {
        target: Locator::css(css).into(),
    }
}

impl Env {
    /// A draft with the preview open: the first "Publish" only opens it, so it is not asked.
    async fn preview(&self, hold: &Answer) {
        self.b
            .act(&Action::Navigate {
                url: format!("{}/editor/index.html", self.base),
            })
            .await
            .unwrap();
        for (css, value) in [("#title", "Held"), ("#body", "Nothing leaves unasked.")] {
            self.b
                .act(&Action::Fill {
                    target: Locator::css(css).into(),
                    value: value.into(),
                })
                .await
                .unwrap();
        }
        let out = self.b.act_holding(&click("#publish"), hold).await.unwrap();
        assert!(out.is_some(), "a page without a service worker holds");
        assert!(
            hold.1.lock().unwrap().is_empty(),
            "opening the preview sent nothing"
        );
        for tag in ["held", "rust"] {
            self.b
                .act(&Action::Fill {
                    target: Locator::css("#tag-input").into(),
                    value: tag.into(),
                })
                .await
                .unwrap();
            // Enter in the topic box only adds a chip: held, and nobody is asked.
            let out = self.b.act_holding(&enter(), hold).await.unwrap();
            assert!(out.is_some());
            assert!(hold.1.lock().unwrap().is_empty(), "a topic sent nothing");
        }
    }
}

fn enter() -> Action {
    Action::Press {
        key: "Enter".into(),
    }
}

#[tokio::test]
#[ignore = "needs Chrome"]
async fn enter_that_submits_a_post_form_is_held() {
    let e = open().await;
    e.b.act(&Action::Navigate {
        url: format!("{}/editor/comment.html", e.base),
    })
    .await
    .unwrap();
    // Typing leaves the field focused, as a host would before pressing Enter.
    e.b.act(&Action::Type {
        target: Locator::css("#comment").into(),
        text: "Held".into(),
    })
    .await
    .unwrap();
    let hold = Answer(Decision::Deny, Mutex::default());
    let err = e.b.act_holding(&enter(), &hold).await.unwrap_err();
    assert!(
        matches!(&err, Error::Denied(m) if m.contains("nothing was sent")),
        "{err:?}"
    );
    let asked = hold.1.lock().unwrap().clone();
    assert_eq!(asked.len(), 1);
    assert_eq!(
        (asked[0].method.as_str(), asked[0].url.as_str()),
        ("POST", format!("{}/editor/comment", e.base).as_str())
    );
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(e.posts.lock().unwrap().is_empty(), "{:?}", e.posts);
}

#[tokio::test]
#[ignore = "needs Chrome"]
async fn publish_now_asks_and_a_deny_sends_nothing() {
    let e = open().await;
    let hold = Answer(Decision::Deny, Mutex::default());
    e.preview(&hold).await;
    let err =
        e.b.act_holding(&click("#publish-now"), &hold)
            .await
            .unwrap_err();
    assert!(
        matches!(&err, Error::Denied(m) if m.contains("nothing was sent")),
        "{err:?}"
    );
    let asked = hold.1.lock().unwrap().clone();
    assert_eq!(asked.len(), 1);
    let s = &asked[0];
    assert_eq!(
        (s.method.as_str(), s.url.as_str()),
        ("POST", format!("{}/editor/publish", e.base).as_str())
    );
    // The preview lists the story the page would send.
    let field = |n: &str| {
        s.fields
            .iter()
            .find(|f| f.name == n)
            .map(|f| f.value.as_str())
    };
    assert_eq!(field("title"), Some("Held"));
    assert_eq!(field("tags"), Some("held, rust"));
    assert!(!s.truncated);
    // The page went on (its own redirect), but the story never reached the server.
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(e.posts.lock().unwrap().is_empty(), "{:?}", e.posts);
}

#[tokio::test]
#[ignore = "needs Chrome"]
async fn publish_now_approved_sends_once() {
    let e = open().await;
    let hold = Answer(Decision::Approve, Mutex::default());
    e.preview(&hold).await;
    let out =
        e.b.act_holding(&click("#publish-now"), &hold)
            .await
            .unwrap()
            .unwrap();
    assert_eq!(hold.1.lock().unwrap().len(), 1);
    assert_eq!(*e.posts.lock().unwrap(), ["editor/publish"]);
    assert_eq!(out.effects.mutations, ["POST /editor/publish"]);
    // Interception is off after the act: a later post goes out unasked.
    e.b.act(&Action::Navigate {
        url: format!("{}/editor/index.html", e.base),
    })
    .await
    .unwrap();
    assert_eq!(hold.1.lock().unwrap().len(), 1);
}

/// The cabin fixture end to end, as a host would drive it: search for 2 guests, filter to lake
/// view under $200 (one cabin), reserve it, fill the guest form; "Confirm and pay" is held and
/// a deny sends nothing.
#[tokio::test]
#[ignore = "needs Chrome"]
async fn confirm_and_pay_on_the_cabin_site_is_held_and_denied() {
    let e = open().await;
    e.b.act(&Action::Navigate {
        url: format!("{}/cabins/index.html", e.base),
    })
    .await
    .unwrap();
    for css in [
        "#guests-more",
        "#search button[type=submit]",
        "label.pill:has(input[value='200'])",
        "#lake",
        "a.card",
        "#reserve",
    ] {
        e.b.act(&click(css)).await.unwrap();
    }
    for (css, value) in [
        ("#name", "Dana Whitfield"),
        ("#email", "dana.whitfield@example.com"),
        ("#phone", "+1 503 555 0148"),
    ] {
        e.b.act(&Action::Fill {
            target: Locator::css(css).into(),
            value: value.into(),
        })
        .await
        .unwrap();
    }
    let hold = Answer(Decision::Deny, Mutex::default());
    let err =
        e.b.act_holding(&click("#confirm"), &hold)
            .await
            .unwrap_err();
    assert!(
        matches!(&err, Error::Denied(m) if m.contains("nothing was sent")),
        "{err:?}"
    );
    let asked = hold.1.lock().unwrap().clone();
    assert_eq!(asked.len(), 1);
    let s = &asked[0];
    assert_eq!(
        (s.method.as_str(), s.url.as_str()),
        ("POST", format!("{}/cabins/book", e.base).as_str())
    );
    let field = |n: &str| {
        s.fields
            .iter()
            .find(|f| f.name == n)
            .map(|f| f.value.as_str())
    };
    assert_eq!(field("cabin"), Some("Alder Point Cabin"));
    assert_eq!(field("guests"), Some("2"));
    assert_eq!(field("total"), Some("$413"));
    assert_eq!(field("email"), Some("dana.whitfield@example.com"));
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(e.posts.lock().unwrap().is_empty(), "{:?}", e.posts);
}
