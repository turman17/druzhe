//! Activity overlay against a real Chrome on the mock ATS form (`fixtures/sites/ats`) and the
//! cabin booking form (`fixtures/sites/cabins`).
//! Run: `CHROME_PATH=... cargo test -p bagent-page --test overlay_chrome -- --ignored`.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use bagent_cdp::{
    CdpTransport, Chrome, WsTransport, close_target, create_target, find_chrome, wait_for_event,
};
use bagent_core::{
    Action, Browser, Decision, Hold, Locator, Sending, SnapshotOpts, Target, WaitCond,
};
use bagent_page::CdpBrowser;
use bagent_page::overlay::WORLD;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

const WAIT: Duration = Duration::from_secs(15);

fn sites() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/sites")
}

/// Serves `fixtures/sites` on 127.0.0.1 and returns the port.
async fn serve() -> u16 {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    tokio::spawn(async move {
        loop {
            let Ok((mut s, _)) = l.accept().await else {
                return;
            };
            tokio::spawn(async move {
                let mut buf = vec![0; 8192];
                let n = s.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let path = req.split_whitespace().nth(1).unwrap_or("/");
                let file = path.split('?').next().unwrap().trim_start_matches('/');
                let kind = match file.rsplit('.').next() {
                    Some("css") => "text/css",
                    Some("js") => "text/javascript",
                    _ => "text/html; charset=utf-8",
                };
                let (status, body) = match std::fs::read(sites().join(file)) {
                    Ok(b) if !file.contains("..") => ("200 OK", b),
                    _ => ("404 Not Found", b"not found".to_vec()),
                };
                let head = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: {kind}\r\n\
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

struct Env {
    _chrome: Chrome,
    t: Arc<dyn CdpTransport>,
    session: String,
    b: CdpBrowser,
    base: String,
}

async fn open() -> Env {
    let base = format!("http://127.0.0.1:{}", serve().await);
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
    let session = attached.params["sessionId"].as_str().unwrap().to_string();
    let b = CdpBrowser::attach(t.clone(), Some(&session)).await.unwrap();
    chrome.cover_if_asked().await.unwrap();
    Env {
        _chrome: chrome,
        t,
        session,
        b,
        base,
    }
}

/// Evaluates `expr` in the main world of the page on `session`.
async fn eval_in(t: &dyn CdpTransport, session: &str, expr: &str) -> Value {
    let r = t
        .send(
            Some(session),
            "Runtime.evaluate",
            json!({"expression": expr, "returnByValue": true}),
        )
        .await
        .unwrap();
    r["result"]["value"].clone()
}

/// The overlay's state from its own world on `session`, or null when it is not installed.
async fn overlay_in(t: &dyn CdpTransport, session: &str) -> Value {
    let s = Some(session);
    let tree = t.send(s, "Page.getFrameTree", json!({})).await.unwrap();
    let w = t
        .send(
            s,
            "Page.createIsolatedWorld",
            json!({"frameId": tree["frameTree"]["frame"]["id"], "worldName": WORLD}),
        )
        .await
        .unwrap();
    let r = t
        .send(
            s,
            "Runtime.evaluate",
            json!({"expression": "globalThis.__bagentOverlay?.state() ?? null",
                   "contextId": w["executionContextId"], "returnByValue": true}),
        )
        .await
        .unwrap();
    r["result"]["value"].clone()
}

/// Main-world bounding rect of `sel` on `session`.
async fn rect_in(t: &dyn CdpTransport, session: &str, sel: &str) -> (f64, f64, f64, f64) {
    let r = eval_in(
        t,
        session,
        &format!(
            "(r => [r.x, r.y, r.width, r.height])(document.querySelector({}).getBoundingClientRect())",
            json!(sel)
        ),
    )
    .await;
    let n = |i: usize| r[i].as_f64().unwrap();
    (n(0), n(1), n(2), n(3))
}

impl Env {
    async fn go(&self, page: &str) {
        self.act(Action::Navigate {
            url: format!("{}/{page}", self.base),
        })
        .await;
    }

    async fn act(&self, a: Action) {
        self.b.act(&a).await.unwrap();
    }

    async fn send(&self, method: &str, params: Value) -> Value {
        self.t
            .send(Some(&self.session), method, params)
            .await
            .unwrap()
    }

    /// Evaluates `expr` in the page's main world.
    async fn eval(&self, expr: &str) -> Value {
        eval_in(self.t.as_ref(), &self.session, expr).await
    }

    /// The overlay's state from its own world, or null when it is not installed.
    async fn overlay(&self) -> Value {
        overlay_in(self.t.as_ref(), &self.session).await
    }

    /// Main-world bounding rect of `sel`.
    async fn rect(&self, sel: &str) -> (f64, f64, f64, f64) {
        rect_in(self.t.as_ref(), &self.session, sel).await
    }

    async fn host(&self) -> Value {
        self.eval(
            "(h => h && {shadow: h.shadowRoot !== null, hidden: h.getAttribute('aria-hidden'), \
             role: h.getAttribute('role'), events: getComputedStyle(h).pointerEvents, \
             parent: h.parentNode === document.documentElement})\
             (document.querySelector('bagent-overlay'))",
        )
        .await
    }

    async fn snapshots(&self) -> (String, String, String) {
        let full = self.b.snapshot(&SnapshotOpts::default()).await.unwrap();
        let inter = self
            .b
            .snapshot(&SnapshotOpts {
                interactive: true,
                ..Default::default()
            })
            .await
            .unwrap();
        (full.text, inter.text, self.b.read_text(None).await.unwrap())
    }
}

fn close(a: f64, b: f64) -> bool {
    (a - b).abs() <= 1.0
}

/// The cursor points at the target's center, a ring surrounds it, the dock is off it and
/// nothing frames the page.
fn assert_points_at(state: &Value, (x, y, w, h): (f64, f64, f64, f64)) {
    let c = &state["cursor"];
    let got = |k: &str| c[k].as_f64().unwrap_or(f64::NAN);
    assert!(
        close(got("x"), (x + w / 2.0).round()) && close(got("y"), (y + h / 2.0).round()),
        "cursor {c} vs target center of ({x}, {y}, {w}, {h})"
    );
    let r = &state["ring"];
    let n = |k: &str| r[k].as_f64().unwrap_or(f64::NAN);
    assert!(
        n("x") < x && n("y") < y && n("x") + n("w") > x + w && n("y") + n("h") > y + h,
        "ring {r} around ({x}, {y}, {w}, {h})"
    );
    let d = &state["dock"]["rect"];
    let n = |k: &str| d[k].as_f64().unwrap_or(f64::NAN);
    assert!(
        n("x") > x + w || n("x") + n("w") < x || n("y") > y + h || n("y") + n("h") < y,
        "dock {d} over ({x}, {y}, {w}, {h})"
    );
    assert_eq!(state["frame"], false, "{state}");
    assert_eq!(state["working"], true, "{state}");
}

fn css(s: &str) -> Target {
    Locator::css(s).into()
}

#[tokio::test]
#[ignore = "launches Chrome; set CHROME_PATH or install Chrome for Testing"]
async fn overlay_on_ats_form() {
    let e = open().await;
    e.go("ats/index.html").await;
    let off = e.snapshots().await;

    e.b.set_overlay(true).await.unwrap();
    assert_eq!(
        e.host().await,
        json!({"shadow": false, "hidden": "true", "role": "presentation", "events": "none",
               "parent": true})
    );
    assert_eq!(e.eval("typeof __bagentOverlay").await, "undefined");
    assert_eq!(e.snapshots().await, off, "overlay leaked into the snapshot");

    // Before any action the cursor is already in view, right of and below the middle, floating.
    let st = e.overlay().await;
    let (w, h) = (
        e.eval("innerWidth").await.as_f64().unwrap(),
        e.eval("innerHeight").await.as_f64().unwrap(),
    );
    assert!(
        close(st["cursor"]["x"].as_f64().unwrap(), (w * 0.6).round())
            && close(st["cursor"]["y"].as_f64().unwrap(), (h * 0.62).round()),
        "{st} in {w}x{h}"
    );
    assert_eq!(st["floating"], true, "{st}");
    // The dock waits in the bottom-right corner, teal, with a Stop the page can't call.
    let d = &st["dock"];
    assert_eq!(d["status"], "Druzhe", "{st}");
    assert_eq!(d["stop"], true, "{st}");
    assert_eq!(d["color"], "rgb(45, 212, 191)", "{st}");
    let r = &d["rect"];
    assert!(
        r["x"].as_f64().unwrap() > w / 2.0 && r["y"].as_f64().unwrap() > h / 2.0,
        "{st}"
    );
    assert_eq!(st["frame"], false, "{st}");
    assert_eq!(e.eval("typeof __druzheStop").await, "undefined");

    // fill: highlight on the field, caption names the field, never the value.
    let first = Locator {
        label: Some("First Name *".into()),
        ..Default::default()
    };
    e.act(Action::Fill {
        target: first.into(),
        value: "Ada".into(),
    })
    .await;
    let st = e.overlay().await;
    assert_eq!(st["caption"], "Typing in First Name *");
    assert_eq!(st["dock"]["status"], "Druzhe · working", "{st}");
    assert_points_at(&st, e.rect("#first_name").await);
    e.act(Action::Fill {
        target: css("#email"),
        value: "ada@example.com".into(),
    })
    .await;
    let st = e.overlay().await;
    assert_eq!(st["caption"], "Typing");
    assert!(!st.to_string().contains("ada@"));
    assert_points_at(&st, e.rect("#email").await);

    // click: the drawn cursor is at the target center at mousedown, and the click lands.
    e.act(Action::Click {
        target: css("input[name=visa_sponsorship][value=no]"),
    })
    .await;
    let st = e.overlay().await;
    let (x, y, w, h) = e.rect("input[name=visa_sponsorship][value=no]").await;
    assert_points_at(&st, (x, y, w, h));
    let down = &st["down"];
    assert!(
        close(down["x"].as_f64().unwrap(), (x + w / 2.0).round())
            && close(down["y"].as_f64().unwrap(), (y + h / 2.0).round()),
        "cursor at mousedown {down} vs target center"
    );
    assert_eq!(
        e.eval("document.querySelector('input[name=visa_sponsorship][value=no]').checked")
            .await,
        true
    );
    assert_eq!(
        e.eval("document.getElementById('first_name').value").await,
        "Ada"
    );

    // A move across the page glides, and the glide grows with distance, with a comet trail;
    // the cursor floats.
    assert!(st["glide"].as_u64().unwrap() >= 120, "{st}");
    assert_eq!(st["trail"], 4, "{st}");
    assert_eq!(st["floating"], true, "{st}");

    // Waiting for the user: the cursor breathes and the caption stays; then it ends.
    e.b.overlay_waiting(Some("Waiting for you: solve the check"))
        .await;
    let w = e.overlay().await;
    assert_eq!(
        (w["waiting"].clone(), w["caption"].clone()),
        (json!(true), json!("Waiting for you: solve the check")),
        "{w}"
    );
    assert_eq!(w["dock"]["status"], "Druzhe · needs you", "{w}");
    assert_eq!(w["dock"]["color"], "rgb(251, 191, 36)", "{w}");
    e.b.overlay_waiting(None).await;
    assert_eq!(e.overlay().await["waiting"], false);

    // A target in the dock's corner: the dock moves off it first, so the click lands.
    e.eval(
        "(() => { const b = document.createElement('button'); b.id = 'corner'; \
         b.textContent = 'Corner'; b.style.cssText = 'position:fixed;right:20px;bottom:20px'; \
         b.onclick = () => { b.dataset.hit = '1'; }; document.body.appendChild(b); })()",
    )
    .await;
    e.act(Action::Click {
        target: css("#corner"),
    })
    .await;
    assert_points_at(&e.overlay().await, e.rect("#corner").await);
    assert_eq!(
        e.eval("document.querySelector('#corner').dataset.hit")
            .await,
        "1"
    );

    // Stop: the page's own events never reach it; a real click does.
    let mut stops = e.b.dock_stops();
    e.eval(
        "document.querySelector('bagent-overlay').dispatchEvent(new MouseEvent('click', \
         {bubbles: true}))",
    )
    .await;
    let at = e.overlay().await["dock"]["stopAt"].clone();
    for kind in ["mousePressed", "mouseReleased"] {
        e.send(
            "Input.dispatchMouseEvent",
            json!({"type": kind, "x": at["x"], "y": at["y"], "button": "left", "clickCount": 1}),
        )
        .await;
    }
    tokio::time::timeout(WAIT, stops.next())
        .await
        .expect("the dock's Stop reached the daemon");
    let st = e.overlay().await;
    assert_eq!(st["stops"], 1, "{st}");
    assert_eq!(st["dock"]["status"], "Druzhe · stopping", "{st}");
    // Druzhe acts on it and says so: the dock does not hang on "stopping".
    e.b.overlay_stopped().await;
    let st = e.overlay().await;
    assert_eq!(st["dock"]["status"], "Druzhe · stopped", "{st}");

    // reduced motion: the cursor jumps, so there is no glide to wait for.
    e.send(
        "Emulation.setEmulatedMedia",
        json!({"features": [{"name": "prefers-reduced-motion", "value": "reduce"}]}),
    )
    .await;
    e.act(Action::Click {
        target: css("#phone"),
    })
    .await;
    let st = e.overlay().await;
    assert_eq!(st["glide"], 0, "{st}");
    assert_eq!(st["trail"], 0, "{st}");
    assert_eq!(st["floating"], false, "{st}");
    assert_points_at(&st, e.rect("#phone").await);

    // idle: the ring and the step fade out on their own.
    tokio::time::sleep(Duration::from_millis(2600)).await;
    let st = e.overlay().await;
    assert_eq!(st["working"], false, "{st}");
    assert_eq!(st["caption"], "", "{st}");
    assert_eq!(st["ring"], Value::Null, "{st}");

    // survives navigation, and the new document's snapshot is unaffected.
    e.go("ats/confirmation.html").await;
    assert_eq!(e.host().await["parent"], true);
    assert_eq!(e.overlay().await["attached"], true);
    let on = e.snapshots().await;

    // turned off: gone now and on the next document.
    e.b.set_overlay(false).await.unwrap();
    assert_eq!(e.host().await, Value::Null);
    assert_eq!(e.snapshots().await, on);
    e.go("ats/index.html").await;
    assert_eq!(e.host().await, Value::Null);
    assert_eq!(e.overlay().await, Value::Null);
}

/// Approves, keeping the overlay's state at the moment it was asked.
struct AskedAt {
    t: Arc<dyn CdpTransport>,
    session: String,
    state: Mutex<Option<Value>>,
}

#[async_trait]
impl Hold for AskedAt {
    async fn approve(&self, _: &Sending) -> bagent_core::Result<Decision> {
        let st = overlay_in(self.t.as_ref(), &self.session).await;
        *self.state.lock().unwrap() = Some(st);
        Ok(Decision::Approve)
    }
}

#[tokio::test]
#[ignore = "launches Chrome; set CHROME_PATH or install Chrome for Testing"]
async fn overlay_follows_fills_and_held_clicks_on_a_new_tab() {
    let e = open().await;
    let t = e.t.clone();
    // Like `tab_open`: the tab opens on the page and the overlay goes on while it loads.
    for _ in 0..3 {
        let id = create_target(
            t.as_ref(),
            &format!("{}/cabins/book.html?id=alder-point", e.base),
        )
        .await
        .unwrap();
        let s = t
            .send(
                None,
                "Target.attachToTarget",
                json!({"targetId": id, "flatten": true}),
            )
            .await
            .unwrap()["sessionId"]
            .as_str()
            .unwrap()
            .to_string();
        let b = CdpBrowser::attach(t.clone(), Some(&s)).await.unwrap();
        b.set_overlay(true).await.unwrap();
        b.act(&Action::Wait {
            cond: WaitCond::Load,
        })
        .await
        .unwrap();

        // fill: the cursor glides to each field and rings it.
        for (sel, value) in [
            ("#name", "Ada Lovelace"),
            ("#email", "ada@example.com"),
            ("#phone", "+1 555 0100"),
        ] {
            b.act(&Action::Fill {
                target: css(sel),
                value: value.into(),
            })
            .await
            .unwrap();
            let st = overlay_in(t.as_ref(), &s).await;
            assert_eq!(st["caption"], "Typing", "{st}");
            assert!(st["glide"].as_u64().unwrap() > 0, "{sel}: {st}");
            assert_points_at(&st, rect_in(t.as_ref(), &s, sel).await);
        }

        // A held click: the cursor is on the button before the user is asked.
        let hold = AskedAt {
            t: t.clone(),
            session: s.clone(),
            state: Mutex::default(),
        };
        b.act_holding(
            &Action::Click {
                target: css("#confirm"),
            },
            &hold,
        )
        .await
        .unwrap();
        let st = hold
            .state
            .lock()
            .unwrap()
            .take()
            .expect("the click was held");
        assert!(st["glide"].as_u64().unwrap() > 0, "{st}");
        assert_eq!(st["caption"], "Clicking", "{st}");
        assert_points_at(&st, rect_in(t.as_ref(), &s, "#confirm").await);
        close_target(t.as_ref(), &id).await.unwrap();
    }
}
