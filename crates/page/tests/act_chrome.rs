//! Actions against a real Chrome on local fixtures (`tests/fixtures/act/`), served over HTTP so
//! `127.0.0.1` vs `localhost` gives a cross-site, out-of-process iframe.
//! Run: `CHROME_PATH=... cargo test -p bagent-page --test act_chrome -- --ignored`.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use bagent_cdp::{CdpTransport, Chrome, WsTransport, find_chrome, wait_for_event};
use bagent_core::{Action, Browser, Locator, Postcondition, SnapshotOpts, Target, WaitCond};
use bagent_page::CdpBrowser;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

const WAIT: Duration = Duration::from_secs(15);

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/act")
}

/// Serves `tests/fixtures/act` on 127.0.0.1 and returns the port.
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
                let (status, body) = match std::fs::read(fixtures().join(file)) {
                    Ok(b) if !file.contains("..") => ("200 OK", b),
                    _ => ("404 Not Found", b"not found".to_vec()),
                };
                let head = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\n\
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
    Env {
        _chrome: chrome,
        t,
        session,
        b,
        base,
    }
}

impl Env {
    async fn go(&self, page: &str) {
        let out = self
            .b
            .act(&Action::Navigate {
                url: format!("{}/{page}", self.base),
            })
            .await
            .unwrap();
        assert!(out.navigated);
    }

    async fn act(&self, a: Action) -> bagent_core::Result<bagent_core::ActOutcome> {
        self.b.act(&a).await
    }

    async fn eval(&self, expr: &str) -> Value {
        let r = self
            .t
            .send(
                Some(&self.session),
                "Runtime.evaluate",
                json!({"expression": expr, "returnByValue": true}),
            )
            .await
            .unwrap();
        r["result"]["value"].clone()
    }

    async fn until(&self, p: Postcondition) {
        self.act(Action::Wait {
            cond: WaitCond::Until(p),
        })
        .await
        .unwrap();
    }
}

fn css(s: &str) -> Target {
    Locator::css(s).into()
}

fn text_in(sel: &str, text: &str) -> Postcondition {
    Postcondition::TextContains {
        target: Some(Locator::css(sel)),
        text: text.into(),
    }
}

#[tokio::test]
#[ignore = "launches Chrome; set CHROME_PATH or install Chrome for Testing"]
async fn form_controls() {
    let e = open().await;
    e.go("form.html").await;

    // fill through the native setter reaches a tracker-controlled input.
    let name = Locator {
        label: Some("Full name".into()),
        ..Default::default()
    };
    e.act(Action::Fill {
        target: name.clone().into(),
        value: "Ada".into(),
    })
    .await
    .unwrap();
    assert!(
        e.b.check(&text_in("#name-state", "state: Ada"))
            .await
            .unwrap()
    );
    // fill replaces, and a ref from a snapshot works as a target.
    let snap =
        e.b.snapshot(&SnapshotOpts {
            interactive: true,
            ..Default::default()
        })
        .await
        .unwrap();
    // Ref names keep the label's trailing space; compare trimmed.
    let email = snap
        .refs
        .iter()
        .find(|r| r.name.trim() == "Email")
        .unwrap_or_else(|| panic!("{}", snap.text))
        .r#ref;
    for v in ["x@y.z", "ada@example.com"] {
        e.act(Action::Fill {
            target: email.into(),
            value: v.into(),
        })
        .await
        .unwrap();
    }
    assert_eq!(
        e.eval("document.getElementById('email').value").await,
        "ada@example.com"
    );

    // type appends at the end with key events; newlines become Enter.
    let bio = Target::Locator(Locator::role("textbox", "Bio"));
    e.act(Action::Fill {
        target: bio.clone(),
        value: "Hi".into(),
    })
    .await
    .unwrap();
    e.act(Action::Type {
        target: bio.clone(),
        text: " there\nbye".into(),
    })
    .await
    .unwrap();
    assert!(
        e.b.check(&Postcondition::ValueEquals {
            target: Locator::css("#bio"),
            value: "Hi there\nbye".into(),
        })
        .await
        .unwrap()
    );

    // select by label or value; multi-select; errors list the options.
    e.act(Action::Select {
        target: css("#country"),
        values: vec!["Canada".into()],
    })
    .await
    .unwrap();
    assert_eq!(
        e.eval("document.getElementById('country').value").await,
        "ca"
    );
    e.act(Action::Select {
        target: css("#langs"),
        values: vec!["en".into(), "German".into()],
    })
    .await
    .unwrap();
    assert_eq!(
        e.eval(
            "Array.from(document.getElementById('langs').selectedOptions).map(o => o.value).join()"
        )
        .await,
        "en,de"
    );
    let err = e
        .act(Action::Select {
            target: css("#country"),
            values: vec!["Mars".into()],
        })
        .await
        .unwrap_err();
    assert!(err.to_string().contains("\"Canada\""), "{err}");

    // check / uncheck; a hidden input is toggled through its label; radios can't be unchecked.
    e.act(Action::Check {
        target: css("#terms"),
        checked: true,
    })
    .await
    .unwrap();
    e.act(Action::Check {
        target: css("#terms"),
        checked: true,
    })
    .await
    .unwrap();
    assert_eq!(
        e.eval("document.getElementById('terms').checked").await,
        true
    );
    e.act(Action::Check {
        target: css("#terms"),
        checked: false,
    })
    .await
    .unwrap();
    assert_eq!(
        e.eval("document.getElementById('terms').checked").await,
        false
    );
    e.act(Action::Check {
        target: css("#news"),
        checked: true,
    })
    .await
    .unwrap();
    assert_eq!(
        e.eval("document.getElementById('news').checked").await,
        true
    );
    let small = Target::Locator(Locator::role("radio", "Small"));
    let err = e
        .act(Action::Check {
            target: small,
            checked: false,
        })
        .await
        .unwrap_err();
    assert!(err.to_string().contains("can't be unchecked"), "{err}");
    e.act(Action::Check {
        target: Locator::role("radio", "Large").into(),
        checked: true,
    })
    .await
    .unwrap();
    assert_eq!(
        e.eval("document.querySelector('[name=size]:checked').value")
            .await,
        "l"
    );

    // upload two files.
    let dir = std::env::temp_dir().join(format!("bagent-act-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let files: Vec<String> = ["cv.pdf", "letter.txt"]
        .iter()
        .map(|f| {
            let p = dir.join(f);
            std::fs::write(&p, "x").unwrap();
            p.to_string_lossy().into_owned()
        })
        .collect();
    e.b.set_upload_dirs(vec![dir.clone()]).await;
    e.act(Action::Upload {
        target: Locator::label_of("Resume"),
        paths: files,
    })
    .await
    .unwrap();
    e.until(text_in("#files", "cv.pdf,letter.txt")).await;

    // A page that takes the file and clears the input at once still got it.
    let cover = dir.join("cover.txt");
    std::fs::write(&cover, "x").unwrap();
    e.act(Action::Upload {
        target: css("#cover"),
        paths: vec![cover.to_string_lossy().into_owned()],
    })
    .await
    .unwrap();
    e.until(text_in("#cover-name", "cover.txt")).await;
    assert_eq!(
        e.eval("document.getElementById('cover').files.length")
            .await,
        0
    );
}

trait LabelOf {
    fn label_of(l: &str) -> Target;
}

impl LabelOf for Locator {
    fn label_of(l: &str) -> Target {
        Locator {
            label: Some(l.into()),
            ..Default::default()
        }
        .into()
    }
}

#[tokio::test]
#[ignore = "launches Chrome; set CHROME_PATH or install Chrome for Testing"]
async fn click_keys_scroll_and_wait() {
    let e = open().await;
    e.go("form.html").await;

    let out = e
        .act(Action::Click {
            target: Locator::role("button", "Count").into(),
        })
        .await
        .unwrap();
    assert!(!out.navigated);
    assert!(e.b.check(&text_in("#clicks", "clicks: 1")).await.unwrap());

    // A covered element is refused with what covers it, and the click never lands.
    let err = e
        .act(Action::Click {
            target: css("#covered"),
        })
        .await
        .unwrap_err()
        .to_string();
    assert!(err.contains("covered by <span#overlay>"), "{err}");
    assert_eq!(e.eval("document.title").await, "Act form");

    // Key combos reach the focused element; select-all + type replaces.
    let keys = Locator::role("textbox", "Keys");
    e.act(Action::Type {
        target: keys.clone().into(),
        text: "hello".into(),
    })
    .await
    .unwrap();
    e.act(Action::Press {
        key: "Control+Shift+K".into(),
    })
    .await
    .unwrap();
    assert!(
        e.b.check(&text_in("#keylog", "ctrl+shift+K"))
            .await
            .unwrap()
    );
    e.act(Action::Press {
        key: "ControlOrMeta+a".into(),
    })
    .await
    .unwrap();
    e.act(Action::Press {
        key: "Backspace".into(),
    })
    .await
    .unwrap();
    e.act(Action::Type {
        target: keys.clone().into(),
        text: "x".into(),
    })
    .await
    .unwrap();
    assert_eq!(e.eval("document.getElementById('keys').value").await, "x");

    // Wheel scroll, then scroll an element into view.
    e.act(Action::Scroll {
        target: None,
        dx: 0,
        dy: 600,
    })
    .await
    .unwrap();
    e.act(Action::Wait {
        cond: WaitCond::Ms(200),
    })
    .await
    .unwrap();
    assert!(e.eval("window.scrollY").await.as_f64().unwrap() > 0.0);
    e.act(Action::Scroll {
        target: Some(css("#bottom")),
        dx: 0,
        dy: 0,
    })
    .await
    .unwrap();
    let r = e.eval("(() => { const r = document.getElementById('bottom').getBoundingClientRect(); return r.top >= 0 && r.bottom <= innerHeight; })()").await;
    assert_eq!(r, true);

    // A link click navigates and is reported; waits on load, idle and a postcondition.
    let out = e
        .act(Action::Click {
            target: Locator::role("link", "Next page").into(),
        })
        .await
        .unwrap();
    assert!(out.navigated, "{out:?}");
    assert!(out.url.ends_with("/next.html"), "{}", out.url);
    for cond in [
        WaitCond::Load,
        WaitCond::Idle,
        WaitCond::Until(Postcondition::UrlMatches("*/next.html".into())),
    ] {
        e.act(Action::Wait { cond }).await.unwrap();
    }
    assert!(
        e.b.check(&Postcondition::ElementAbsent(Locator::css("#count")))
            .await
            .unwrap()
    );
    assert_eq!(e.b.read_text(None).await.unwrap(), "Next page");
}

#[tokio::test]
#[ignore = "launches Chrome; set CHROME_PATH or install Chrome for Testing"]
async fn click_hit_test_on_pseudo_elements() {
    let e = open().await;
    e.go("switch.html").await;

    // The hit-test lands on the label's ::after knob, which belongs to the switch: click it.
    e.act(Action::Click {
        target: Locator::role("checkbox", "Alerts").into(),
    })
    .await
    .unwrap();
    assert_eq!(
        e.eval("document.getElementById('alerts').checked").await,
        true
    );

    // A ::after of an unrelated element still covers, and names its owner.
    let err = e
        .act(Action::Click {
            target: css("#masked"),
        })
        .await
        .unwrap_err()
        .to_string();
    assert!(err.contains("covered by <span.wrap>"), "{err}");
}

#[tokio::test]
#[ignore = "launches Chrome; set CHROME_PATH or install Chrome for Testing"]
async fn rich_text_editor_takes_typed_text() {
    let e = open().await;
    e.go("editor.html").await;
    let story = Target::Locator(Locator::role("textbox", "Story"));
    e.act(Action::Type {
        target: story.clone(),
        text: "Hello\nWorld".into(),
    })
    .await
    .unwrap();
    e.act(Action::Type {
        target: story,
        text: "!".into(),
    })
    .await
    .unwrap();
    assert_eq!(
        e.eval("document.getElementById('model').textContent").await,
        r#"["Hello","World!"]"#
    );
}

#[tokio::test]
#[ignore = "launches Chrome; set CHROME_PATH or install Chrome for Testing"]
async fn same_process_and_out_of_process_iframes() {
    let e = open().await;
    e.go("frames.html").await;
    let in_frame = |who: &str, l: Locator| Locator {
        frame_url_pattern: Some(format!("*who={who}")),
        ..l
    };
    e.until(Postcondition::ElementPresent(in_frame(
        "oop",
        Locator::css("#btn"),
    )))
    .await;
    let targets =
        e.t.send(None, "Target.getTargets", json!({}))
            .await
            .unwrap();
    assert!(
        targets["targetInfos"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["type"] == "iframe"),
        "the cross-site frame is not out of process: {targets}"
    );

    for who in ["same", "oop"] {
        e.act(Action::Click {
            target: in_frame(who, Locator::role("button", "Inner button")).into(),
        })
        .await
        .unwrap();
        let out = Postcondition::TextContains {
            target: Some(in_frame(who, Locator::css("#out"))),
            text: format!("clicked {who}"),
        };
        assert!(e.b.check(&out).await.unwrap(), "{who}");
        let field = in_frame(who, Locator::role("textbox", "Inner field"));
        e.act(Action::Fill {
            target: field.clone().into(),
            value: "ab".into(),
        })
        .await
        .unwrap();
        e.act(Action::Type {
            target: field.clone().into(),
            text: "cd".into(),
        })
        .await
        .unwrap();
        let v = Postcondition::ValueEquals {
            target: field,
            value: "abcd".into(),
        };
        assert!(e.b.check(&v).await.unwrap(), "{who}");
    }

    // Snapshot refs inside both frames resolve and click.
    e.go("frames.html").await;
    e.until(Postcondition::ElementPresent(in_frame(
        "oop",
        Locator::css("#btn"),
    )))
    .await;
    let snap =
        e.b.snapshot(&SnapshotOpts {
            interactive: true,
            ..Default::default()
        })
        .await
        .unwrap();
    let buttons: Vec<_> = snap
        .refs
        .iter()
        .filter(|r| r.name == "Inner button")
        .collect();
    assert_eq!(buttons.len(), 2, "{}", snap.text);
    for b in buttons {
        e.act(Action::Click {
            target: b.r#ref.into(),
        })
        .await
        .unwrap();
    }
    for who in ["same", "oop"] {
        e.until(Postcondition::TextContains {
            target: Some(in_frame(who, Locator::css("#out"))),
            text: format!("clicked {who}"),
        })
        .await;
    }
}

#[tokio::test]
#[ignore = "launches Chrome; set CHROME_PATH or install Chrome for Testing"]
async fn describe_reads_the_live_element() {
    let e = open().await;
    e.go("guard.html").await;
    let d = |sel: &'static str| {
        let b = &e.b;
        async move { b.describe(Some(&css(sel))).await.unwrap().unwrap() }
    };
    let go = d("#go").await;
    assert_eq!(
        (go.role.as_str(), go.name.as_str()),
        ("button", "Place order")
    );
    assert!(go.submits && go.in_form && go.tag == "button");
    // Top-document nodes leave the origin to the guard (the page URL).
    assert_eq!(go.origin, None);
    // A filled value never shows up in a description.
    e.act(Action::Fill {
        target: css("#email"),
        value: "secret@x.test".into(),
    })
    .await
    .unwrap();
    let email = d("#email").await;
    assert!(!format!("{email:?}").contains("secret"), "{email:?}");
    // aria-label wins the name; the visible text is kept for the guard.
    let later = d("#later").await;
    assert_eq!(later.name, "Next");
    assert_eq!(later.text, "Pay $20");
    assert!(!later.submits);
    // A clickable div has no role; its text names it.
    let pay = d("#pay").await;
    assert_eq!((pay.role.as_str(), pay.name.as_str()), ("", "Pay now"));
    let q = d("#q").await;
    assert!(q.search && !q.in_form);
    // Renamed after any snapshot: describe sees the new name.
    e.eval("document.querySelector('#rename').textContent = 'Delete account'")
        .await;
    assert_eq!(d("#rename").await.name, "Delete account");
    // A target that does not resolve is an error, not a guess.
    assert!(e.b.describe(Some(&css("#nope"))).await.is_err());

    // Focus: nothing focused is the body; then the clicked field.
    e.eval("document.activeElement.blur()").await;
    let f = e.b.describe(None).await.unwrap().unwrap();
    assert_eq!(f.tag, "body");
    e.act(Action::Click {
        target: css("#email"),
    })
    .await
    .unwrap();
    let f = e.b.describe(None).await.unwrap().unwrap();
    assert_eq!((f.role.as_str(), f.name.as_str()), ("textbox", "Email"));
    assert!(f.in_form);
}

#[tokio::test]
#[ignore = "launches Chrome; set CHROME_PATH or install Chrome for Testing"]
async fn describe_lists_required_fields_a_submit_would_leave_invalid() {
    let e = open().await;
    e.go("guard.html").await;
    let d = |sel: &'static str| {
        let b = &e.b;
        async move { b.describe(Some(&css(sel))).await.unwrap().unwrap() }
    };
    assert_eq!(
        d("#send").await.missing,
        ["Full name", "Visa sponsorship", "Resume"]
    );
    // A text field of the form sees the same (Enter in it submits); other forms don't.
    assert_eq!(d("#name").await.missing.len(), 3);
    assert!(d("#go").await.missing.is_empty());
    e.act(Action::Fill {
        target: css("#name"),
        value: "Ada".into(),
    })
    .await
    .unwrap();
    e.act(Action::Check {
        target: css("#visa-no"),
        checked: true,
    })
    .await
    .unwrap();
    assert_eq!(d("#send").await.missing, ["Resume"]);
}

#[tokio::test]
#[ignore = "launches Chrome; set CHROME_PATH or install Chrome for Testing"]
async fn describe_follows_focus_into_frames() {
    let e = open().await;
    e.go("frames.html").await;
    let in_frame = |who: &str| Locator {
        css: Some("#btn".into()),
        frame_url_pattern: Some(format!("*who={who}")),
        ..Locator::default()
    };
    e.until(Postcondition::ElementPresent(in_frame("oop")))
        .await;
    // Same-process frame: focus is followed into it.
    e.act(Action::Click {
        target: in_frame("same").into(),
    })
    .await
    .unwrap();
    let f = e.b.describe(None).await.unwrap().unwrap();
    assert_eq!(
        (f.tag.as_str(), f.name.as_str()),
        ("button", "Inner button")
    );
    // Out-of-process frame: the page only sees the <iframe>; the guard falls back.
    e.act(Action::Click {
        target: in_frame("oop").into(),
    })
    .await
    .unwrap();
    let f = e.b.describe(None).await.unwrap().unwrap();
    assert_eq!(f.tag, "iframe");
    // A target inside the out-of-process frame is described in its own session.
    let t =
        e.b.describe(Some(&in_frame("oop").into()))
            .await
            .unwrap()
            .unwrap();
    assert_eq!(t.name, "Inner button");
    let other = t
        .origin
        .expect("an out-of-process frame reports its own origin");
    assert_ne!(other, e.base);
}
