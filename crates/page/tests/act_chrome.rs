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
                if path.contains("?slow") {
                    tokio::time::sleep(Duration::from_millis(800)).await;
                }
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
    chrome.cover_if_asked().await.unwrap();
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
async fn clicks_in_a_background_tab_wait_for_no_animation() {
    let e = open().await;
    e.go("drawer.html").await;
    // Without the focus emulation Druzhe turns on (as when Chrome really hides the page, e.g. a
    // minimized window), another tab in front means no frames: transitions never advance.
    e.t.send(
        Some(&e.session),
        "Emulation.setFocusEmulationEnabled",
        json!({ "enabled": false }),
    )
    .await
    .unwrap();
    e.t.send(None, "Target.createTarget", json!({"url": "about:blank"}))
        .await
        .unwrap();
    assert_eq!(e.eval("document.visibilityState").await, "hidden");

    // The panel's slide-in is jumped to its end, and the tab stays where it is.
    e.eval("openPanel()").await;
    e.act(Action::Click {
        target: css("#category"),
    })
    .await
    .unwrap();
    assert_eq!(e.eval("document.title").await, "category");
    assert_eq!(e.eval("document.visibilityState").await, "hidden");

    // The backdrop goes only on `transitionend`, which a hidden tab never fires: the click
    // brings the tab to the front once and lands after it is gone.
    e.eval("closeBackdrop()").await;
    e.act(Action::Click {
        target: css("#behind"),
    })
    .await
    .unwrap();
    assert_eq!(e.eval("document.title").await, "behind");
    assert_eq!(e.eval("document.visibilityState").await, "visible");
}

#[tokio::test]
#[ignore = "launches Chrome; set CHROME_PATH or install Chrome for Testing"]
async fn a_new_tab_is_read_only_once_its_page_loaded() {
    let e = open().await;
    let t =
        e.t.send(
            None,
            "Target.createTarget",
            json!({"url": format!("{}/drawer.html?slow", e.base)}),
        )
        .await
        .unwrap();
    let s =
        e.t.send(
            None,
            "Target.attachToTarget",
            json!({"targetId": t["targetId"], "flatten": true}),
        )
        .await
        .unwrap();
    let s = s["sessionId"].as_str().unwrap();
    bagent_page::act::wait_opened(e.t.as_ref(), Some(s)).await;
    let r =
        e.t.send(
            Some(s),
            "Runtime.evaluate",
            json!({"expression": "document.title", "returnByValue": true}),
        )
        .await
        .unwrap();
    assert_eq!(r["result"]["value"], "Drawer");
}

#[tokio::test]
#[ignore = "launches Chrome; set CHROME_PATH or install Chrome for Testing"]
async fn a_click_waits_for_the_navigation_its_request_leads_to() {
    let e = open().await;
    e.go("create.html").await;
    let out = e
        .act(Action::Click {
            target: Locator::role("button", "Start Draft").into(),
        })
        .await
        .unwrap();
    assert!(out.navigated, "{out:?}");
    assert!(out.url.ends_with("/drawer.html"), "{}", out.url);
    assert_eq!(e.eval("document.title").await, "Drawer");
}

#[tokio::test]
#[ignore = "launches Chrome; set CHROME_PATH or install Chrome for Testing"]
async fn upload_through_the_file_picker_a_click_opens() {
    let e = open().await;
    e.go("picker.html").await;
    let dir = std::env::temp_dir().join(format!("bagent-picker-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("cover.png");
    std::fs::write(&file, "x").unwrap();
    e.b.set_upload_dirs(vec![dir.clone()]).await;
    let upload = |target: Target| Action::Upload {
        target,
        paths: vec![file.to_string_lossy().into_owned()],
    };

    e.act(upload(Locator::role("button", "Browse File").into()))
        .await
        .unwrap();
    e.until(text_in("#got", "cover.png")).await;
    e.act(upload(css("#drop"))).await.unwrap();
    e.until(text_in("#dropped", "cover.png")).await;

    // Nothing opens a picker: refused, which says nothing was sent.
    let err = e.act(upload(css("#plain"))).await.unwrap_err();
    assert!(
        matches!(&err, bagent_core::Error::Refused(m) if m.contains("no file picker")),
        "{err}"
    );
}

#[tokio::test]
#[ignore = "launches Chrome; set CHROME_PATH or install Chrome for Testing"]
async fn snapshot_marks_a_closed_side_panel_offscreen() {
    let e = open().await;
    e.go("drawer.html").await;
    let line = |text: &str, name: &str| {
        text.lines()
            .find(|l| l.contains(name))
            .unwrap_or_else(|| panic!("no {name} in {text}"))
            .to_string()
    };
    let opts = SnapshotOpts {
        interactive: true,
        ..Default::default()
    };
    let s = e.b.snapshot(&opts).await.unwrap();
    assert!(
        line(&s.text, "\"Category\"").contains("offscreen"),
        "{}",
        s.text
    );
    assert!(
        !line(&s.text, "\"Behind\"").contains("offscreen"),
        "{}",
        s.text
    );

    e.eval("document.getElementById('panel').style.transition = 'none'; openPanel()")
        .await;
    let s = e.b.snapshot(&opts).await.unwrap();
    assert!(
        !line(&s.text, "\"Category\"").contains("offscreen"),
        "{}",
        s.text
    );
}

#[tokio::test]
#[ignore = "launches Chrome; set CHROME_PATH or install Chrome for Testing"]
async fn unnamed_icon_buttons_say_where_they_are_and_what_is_beside_them() {
    let e = open().await;
    e.go("icons.html").await;
    let s =
        e.b.snapshot(&SnapshotOpts {
            interactive: true,
            ..Default::default()
        })
        .await
        .unwrap();
    let hints: Vec<&str> = s.text.lines().filter(|l| l.contains("button")).collect();
    assert_eq!(hints.len(), 2, "{}", s.text);
    assert!(
        hints[0].contains("at:top-right; by:Words written: 120"),
        "{}",
        s.text
    );
    assert!(hints[1].contains("-left; by:Draft"), "{}", s.text);
}

#[tokio::test]
#[ignore = "launches Chrome; set CHROME_PATH or install Chrome for Testing"]
async fn choices_shown_only_by_styling_look_selected() {
    let e = open().await;
    e.go("chosen.html").await;
    let s =
        e.b.snapshot(&SnapshotOpts {
            interactive: true,
            ..Default::default()
        })
        .await
        .unwrap();
    let marked = |name: &str| {
        s.text
            .lines()
            .find(|l| l.contains(&format!("\"{name}\"")))
            .unwrap_or_else(|| panic!("no {name} in {}", s.text))
            .contains("looks-selected")
    };
    for on in ["AI and ML", "Yes", "Original", "Drafts"] {
        assert!(marked(on), "{on}: {}", s.text);
    }
    for off in [
        "Web3",
        "Business",
        "No",
        "Repost",
        "Overview",
        "Save draft",
        "Cancel",
    ] {
        assert!(!marked(off), "{off}: {}", s.text);
    }
}

#[tokio::test]
#[ignore = "launches Chrome; set CHROME_PATH or install Chrome for Testing"]
async fn a_late_menu_is_seen_and_clicked_where_it_settles() {
    let e = open().await;
    e.go("slash.html").await;
    e.act(Action::Click { target: css("#ed") }).await.unwrap();
    e.act(Action::Press { key: "/".into() }).await.unwrap();
    // The action waits for the page to stop changing: the menu is there right after.
    let s =
        e.b.snapshot(&SnapshotOpts {
            interactive: true,
            ..Default::default()
        })
        .await
        .unwrap();
    assert!(s.text.contains("\"Image\""), "{}", s.text);
    // Clicked once it stopped moving, not where it passed by.
    e.act(Action::Click {
        target: Locator::role("button", "Image").into(),
    })
    .await
    .unwrap();
    assert_eq!(e.eval("document.title").await, "image");
}

#[tokio::test]
#[ignore = "launches Chrome; set CHROME_PATH or install Chrome for Testing"]
async fn dialogs_never_freeze_the_tab_and_nothing_is_agreed_to() {
    let e = open().await;
    e.go("leave.html").await;
    let click = |name: &str| Action::Click {
        target: Locator::role("button", name).into(),
    };
    let out = e.act(click("Notify")).await.unwrap();
    assert!(
        out.note.as_deref().unwrap_or_default().contains("alert"),
        "{out:?}"
    );
    assert_eq!(e.eval("document.title").await, "alerted");
    let out = e.act(click("Delete")).await.unwrap();
    assert!(
        out.note.as_deref().unwrap_or_default().contains("Cancel"),
        "{out:?}"
    );
    assert_eq!(e.eval("document.title").await, "kept");

    // Leaving: the first navigation stays (unsaved work), the next one leaves.
    let away = format!("{}/drawer.html", e.base);
    let err = e
        .act(Action::Navigate { url: away.clone() })
        .await
        .unwrap_err();
    assert!(err.to_string().contains("asked before leaving"), "{err}");
    assert_eq!(e.eval("document.title").await, "kept");
    e.act(Action::Navigate { url: away }).await.unwrap();
    assert_eq!(e.eval("document.title").await, "Drawer");
}

#[tokio::test]
#[ignore = "launches Chrome; set CHROME_PATH or install Chrome for Testing"]
async fn a_button_under_a_floating_bubble_is_clicked_from_mid_window() {
    let e = open().await;
    e.go("bubble.html").await;
    e.act(Action::Click {
        target: Locator::role("button", "Submit").into(),
    })
    .await
    .unwrap();
    assert_eq!(e.eval("document.title").await, "submitted");
}

#[tokio::test]
#[ignore = "launches Chrome; set CHROME_PATH or install Chrome for Testing"]
async fn a_covering_toast_names_its_dismiss_button() {
    let e = open().await;
    e.go("toast.html").await;
    let submit = || Action::Click {
        target: Locator::role("button", "Submit").into(),
    };
    let err = e.act(submit()).await.unwrap_err().to_string();
    assert!(
        err.contains("it has a \"Dismiss notification\" button"),
        "{err}"
    );
    e.act(Action::Click {
        target: Locator::role("button", "Dismiss notification").into(),
    })
    .await
    .unwrap();
    e.act(submit()).await.unwrap();
    assert_eq!(e.eval("document.title").await, "submitted");
}

#[tokio::test]
#[ignore = "launches Chrome; set CHROME_PATH or install Chrome for Testing"]
async fn actions_wait_for_elements_that_are_late_or_briefly_gone() {
    let e = open().await;
    e.go("late.html").await;
    let click = |t: Target| Action::Click { target: t };

    // Not there yet: the click waits for it to appear.
    e.act(click(Locator::role("button", "Start").into()))
        .await
        .unwrap();
    e.act(click(Locator::role("button", "Apply").into()))
        .await
        .unwrap();
    assert_eq!(e.eval("document.title").await, "applied");

    // A ref whose element a re-render removed and put back: found again once it is back.
    let s =
        e.b.snapshot(&SnapshotOpts {
            interactive: true,
            ..Default::default()
        })
        .await
        .unwrap();
    let save = s
        .refs
        .iter()
        .find(|r| r.name == "Save")
        .map(|r| r.r#ref)
        .expect("Save ref");
    e.act(click(css("#rerender"))).await.unwrap();
    e.act(click(Target::Ref(save))).await.unwrap();
    assert_eq!(e.eval("document.title").await, "saved");

    // Hidden a moment longer: the click waits for it to show.
    e.act(click(Locator::role("button", "Re-render").into()))
        .await
        .unwrap();
    e.eval("document.getElementById('fade').style.display = 'none'; setTimeout(() => { document.getElementById('fade').style.display = ''; }, 800)").await;
    e.act(click(css("#fade"))).await.unwrap();
    assert_eq!(e.eval("document.title").await, "faded");
}

/// Visibility, focus and animation frames in one second of the page (or frame) on `session`.
async fn liveness(t: &dyn CdpTransport, session: &str) -> Value {
    let r = t
        .send(
            Some(session),
            "Runtime.evaluate",
            json!({
                "expression": "new Promise(done => { let n = 0; const t0 = performance.now(); \
                    const tick = () => (++n, performance.now() - t0 < 1000 \
                        ? requestAnimationFrame(tick) : finish()); \
                    const finish = () => done([document.visibilityState, document.hasFocus(), n]); \
                    requestAnimationFrame(tick); setTimeout(finish, 1500); })",
                "awaitPromise": true,
                "returnByValue": true,
            }),
        )
        .await
        .unwrap();
    r["result"]["value"].clone()
}

fn assert_live(state: &Value, what: &str) {
    assert_eq!(state[0], "visible", "{what}: {state}");
    assert_eq!(state[1], true, "{what}: {state}");
    // A hidden page renders none; a loaded machine running tests in parallel still a few.
    assert!(
        state[2].as_u64().unwrap() >= 5,
        "{what}: no frames: {state}"
    );
}

#[tokio::test]
#[ignore = "launches Chrome; set CHROME_PATH or install Chrome for Testing"]
async fn a_background_tab_stays_visible_focused_and_rendering() {
    let e = open().await;
    e.go("form.html").await;
    // Another tab in front, as when the user works there.
    e.t.send(None, "Target.createTarget", json!({"url": "about:blank"}))
        .await
        .unwrap();
    assert_live(&liveness(e.t.as_ref(), &e.session).await, "attached");

    // Across a same-site and a cross-site (new process) navigation.
    e.go("next.html").await;
    assert_live(&liveness(e.t.as_ref(), &e.session).await, "navigated");
    e.b.act(&Action::Navigate {
        url: e.base.replace("127.0.0.1", "localhost") + "/frames.html",
    })
    .await
    .unwrap();
    assert_live(&liveness(e.t.as_ref(), &e.session).await, "cross-site");

    // An out-of-process iframe renders and takes focus.
    e.until(Postcondition::ElementPresent(Locator {
        frame_url_pattern: Some("*who=oop".into()),
        ..Locator::css("#btn")
    }))
    .await;
    let targets =
        e.t.send(None, "Target.getTargets", json!({}))
            .await
            .unwrap();
    let frame = targets["targetInfos"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["type"] == "iframe")
        .expect("the cross-site frame is out of process")["targetId"]
        .clone();
    let s =
        e.t.send(
            None,
            "Target.attachToTarget",
            json!({"targetId": frame, "flatten": true}),
        )
        .await
        .unwrap();
    let frame_session = s["sessionId"].as_str().unwrap();
    e.t.send(Some(frame_session), "Runtime.enable", json!({}))
        .await
        .unwrap();
    // A frame has focus once something in it does, as a click on its field gives it.
    e.t.send(
        Some(frame_session),
        "Runtime.evaluate",
        json!({"expression": "document.getElementById('btn').focus()"}),
    )
    .await
    .unwrap();
    assert_live(&liveness(e.t.as_ref(), frame_session).await, "OOPIF");

    // A re-attach (a restarted daemon): the old session goes, the new one keeps the page live.
    let target =
        e.t.send(Some(&e.session), "Target.getTargetInfo", json!({}))
            .await
            .unwrap()["targetInfo"]["targetId"]
            .clone();
    let s =
        e.t.send(
            None,
            "Target.attachToTarget",
            json!({"targetId": target, "flatten": true}),
        )
        .await
        .unwrap();
    let again = s["sessionId"].as_str().unwrap().to_string();
    e.t.send(
        None,
        "Target.detachFromTarget",
        json!({"sessionId": e.session}),
    )
    .await
    .unwrap();
    let _b = CdpBrowser::attach(e.t.clone(), Some(&again)).await.unwrap();
    assert_live(&liveness(e.t.as_ref(), &again).await, "re-attached");
}

#[tokio::test]
#[ignore = "launches Chrome; set CHROME_PATH or install Chrome for Testing"]
async fn a_typeahead_in_a_background_tab_takes_a_picked_suggestion() {
    let e = open().await;
    e.go("typeahead.html").await;
    // Another tab in front: without focus emulation this page is hidden and never focused, so
    // its suggestions close (on blur) and the accessibility query waits on a frame forever.
    e.t.send(None, "Target.createTarget", json!({"url": "about:blank"}))
        .await
        .unwrap();
    assert_eq!(e.eval("document.hasFocus()").await, true);
    e.act(Action::Type {
        target: css("#loc"),
        text: "Lis".into(),
    })
    .await
    .unwrap();
    e.act(Action::Click {
        target: Locator::role("option", "Lisbon, Portugal").into(),
    })
    .await
    .unwrap();
    assert_eq!(
        e.eval("document.getElementById('loc').value").await,
        "Lisbon, Portugal"
    );
}

#[tokio::test]
#[ignore = "launches Chrome; set CHROME_PATH or install Chrome for Testing"]
async fn stop_ends_waits_in_progress_at_once() {
    let e = open().await;
    e.go("late.html").await;
    let halt = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let press_stop_in = |ms| {
        let h = halt.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(ms)).await;
            h.store(true, std::sync::atomic::Ordering::SeqCst);
        })
    };
    // A wait for text that never comes (15 s) and a click on a button that never appears (5 s).
    for a in [
        Action::Wait {
            cond: WaitCond::Until(Postcondition::TextContains {
                target: None,
                text: "never shown".into(),
            }),
        },
        Action::Click {
            target: Locator::role("button", "Never there").into(),
        },
    ] {
        halt.store(false, std::sync::atomic::Ordering::SeqCst);
        press_stop_in(300);
        let t = std::time::Instant::now();
        let err = bagent_page::halting(halt.clone(), e.act(a))
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("pressed Stop"), "{err}");
        assert!(
            t.elapsed() < Duration::from_millis(1500),
            "took {:?}",
            t.elapsed()
        );
    }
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

#[tokio::test]
#[ignore = "launches Chrome; set CHROME_PATH or install Chrome for Testing"]
async fn form_lists_every_field_kind() {
    let e = open().await;
    e.go("fields.html").await;
    let form = |scope: Option<&str>| SnapshotOpts {
        form: true,
        scope: scope.map(String::from),
        ..Default::default()
    };
    let s = e.b.snapshot(&form(Some("#apply"))).await.unwrap();
    // Refs differ by run; the rest is the listing.
    let text: String = s
        .text
        .lines()
        .map(|l| match l.split_once(" [ref=e") {
            Some((a, b)) => format!("{a} [ref]{}\n", &b[b.find(']').unwrap() + 1..]),
            None => format!("{l}\n"),
        })
        .collect();
    assert_eq!(
        text,
        r#"- text "Full name" [ref] required: Ada
- text "Email" [ref] type=email required
- text "Password" [ref] type=password: (set, hidden)
- text "Cover note" [ref] type=textarea: Hello
- select "Country" [ref]: France
  options: "Choose", "Spain", "France" (selected)
- radio group "Size" required:
  - radio "Small" [ref] unchecked
  - radio "Large" [ref] checked
- checkbox group "Toppings":
  - checkbox "Cheese" [ref] checked
  - checkbox "Ham" [ref] unchecked
- checkbox "I agree" [ref] unchecked
- combobox "City" [ref] expanded=true: Ma
  options: "Madrid" (selected), "Malaga"
- combobox "Browser" [ref]
  options: "Chrome", "Firefox"
- file "Resume" [css=#cv] accept=.pdf
- switch "Notify me" [ref] checked
- toggle "Bold" [ref] not pressed
"#
    );
    // Its refs act: the email, and the hidden "Ham" checkbox through its label.
    let r = |name: &str| {
        let line = s.text.lines().find(|l| l.contains(name)).unwrap();
        let id = line
            .split("[ref=e")
            .nth(1)
            .unwrap()
            .split(']')
            .next()
            .unwrap();
        Target::Ref(bagent_core::Ref(id.parse().unwrap()))
    };
    e.act(Action::Fill {
        target: r("\"Email\""),
        value: "ada@example.com".into(),
    })
    .await
    .unwrap();
    e.act(Action::Click {
        target: r("\"Ham\""),
    })
    .await
    .unwrap();
    let s = e.b.snapshot(&form(Some("#apply"))).await.unwrap();
    assert!(s.text.contains("required: ada@example.com"), "{}", s.text);
    assert!(s.text.contains(r#"checkbox "Ham" [ref="#), "{}", s.text);
    assert!(
        !s.text.contains(r#"Ham" [ref=e14] unchecked"#)
            && s.text
                .lines()
                .any(|l| l.contains("\"Ham\"") && l.ends_with(" checked")),
        "{}",
        s.text
    );
    // The whole page has the field outside the form too; a missing scope is an error.
    let all = e.b.snapshot(&form(None)).await.unwrap();
    assert!(
        all.text.starts_with("- text \"Outside the form\""),
        "{}",
        all.text
    );
    assert!(e.b.snapshot(&form(Some("#nope"))).await.is_err());
}

#[tokio::test]
#[ignore = "launches Chrome; set CHROME_PATH or install Chrome for Testing"]
async fn form_names_fields_by_their_question_and_shows_a_chosen_value() {
    let e = open().await;
    e.go("captions.html").await;
    let s =
        e.b.snapshot(&SnapshotOpts {
            form: true,
            ..Default::default()
        })
        .await
        .unwrap();
    let text: String = s
        .text
        .lines()
        .map(|l| match l.split_once(" [ref=e") {
            Some((a, b)) => format!("{a} [ref]{}\n", &b[b.find(']').unwrap() + 1..]),
            None => format!("{l}\n"),
        })
        .collect();
    assert_eq!(
        text,
        r#"- combobox "Location" [ref] expanded=false
- radio group "Do you need a visa?":
  - radio "Yes" [ref] unchecked
  - radio "No" [ref] unchecked
- toggle "Yes" [ref] not pressed
- toggle "No" [ref] not pressed
- checkbox "Can you work remotely?" [ref] unchecked
- combobox "Language" [ref] expanded=false: German
- combobox "Level" [ref] expanded=false
- text "From" [ref]
- text "To" [ref]
"#
    );
}
