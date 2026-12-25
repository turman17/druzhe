//! Activity overlay: a companion dock in a corner (status, step, Stop), an agent cursor that
//! glides to each target with a short comet trail and ripples on click, and a soft ring on the
//! target. It lives in an isolated world (`overlay.js`), re-injected into every new document,
//! under an aria-hidden, pointer-events:none host, so snapshots and page scripts do not see it;
//! the dock moves off each target before the click's hit-test. The dock's Stop calls a binding
//! that exists only in that world ([`DockStops`]). Everything here is best effort: an overlay
//! failure never fails an action.

use std::time::Duration;

use bagent_cdp::{CdpTransport, Event};
use bagent_core::{Action, Result, Target};
use serde_json::{Value, json};
use tokio::sync::broadcast;
use tokio::time::sleep;

use crate::act::{Frames, frame_offset, top_frame};
use crate::refs::RefMap;
use crate::resolve::ResolvedNode;

/// Name of the isolated world the overlay runs in.
pub const WORLD: &str = "bagent-overlay";
const SCRIPT: &str = include_str!("overlay.js");
/// The binding the dock's Stop calls, added to the overlay world only.
pub const STOP_BINDING: &str = "__druzheStop";
const CAPTION_NAME_MAX: usize = 40;

/// The overlay while it is on: the id of its per-document script.
#[derive(Debug)]
pub struct Overlay {
    script: String,
}

impl Overlay {
    /// Injects the overlay into the current document of `top` and every document it loads next.
    pub async fn enable(cdp: &dyn CdpTransport, top: Option<&str>) -> Result<Self> {
        // Before the script, so the first document's dock can already stop.
        cdp.send(
            top,
            "Runtime.addBinding",
            json!({"name": STOP_BINDING, "executionContextName": WORLD}),
        )
        .await?;
        let r = cdp
            .send(
                top,
                "Page.addScriptToEvaluateOnNewDocument",
                json!({"source": SCRIPT, "worldName": WORLD}),
            )
            .await?;
        let o = Self {
            script: r["identifier"].as_str().unwrap_or_default().to_string(),
        };
        // A tab still loading can swap documents under this first install. The overlay stays
        // on regardless: the script above and every later step install it again.
        let _ = run(cdp, top, "0").await;
        Ok(o)
    }

    /// Removes the overlay from the current document and stops injecting it.
    pub async fn disable(self, cdp: &dyn CdpTransport, top: Option<&str>) -> Result<()> {
        cdp.send(
            top,
            "Page.removeScriptToEvaluateOnNewDocument",
            json!({ "identifier": self.script }),
        )
        .await?;
        run(cdp, top, "__bagentOverlay.remove()").await?;
        cdp.send(
            top,
            "Runtime.removeBinding",
            json!({ "name": STOP_BINDING }),
        )
        .await?;
        Ok(())
    }

    /// Before an action: highlights `node` and glides the cursor to it (waiting for the glide),
    /// or only shows the caption when there is no target or its box can't be found.
    pub async fn before(
        &self,
        cdp: &dyn CdpTransport,
        frames: &Frames,
        node: Option<&ResolvedNode>,
        caption: &str,
    ) {
        let top = frames.top.as_deref();
        let rect = match node {
            Some(n) => rect(cdp, frames, n).await,
            None => None,
        };
        let op = match rect {
            Some(r) => format!("__bagentOverlay.point({r}, {})", json!(caption)),
            None => format!("__bagentOverlay.say({})", json!(caption)),
        };
        if let Ok(ms) = run(cdp, top, &op).await
            && let Some(ms) = ms.as_u64().filter(|&ms| ms > 0)
        {
            sleep(Duration::from_millis(ms)).await;
            let _ = run(cdp, top, "__bagentOverlay.land()").await;
        }
    }

    /// After a click: a ripple under the cursor.
    pub async fn clicked(&self, cdp: &dyn CdpTransport, top: Option<&str>) {
        let _ = run(cdp, top, "__bagentOverlay.ripple()").await;
    }

    /// After the user's Stop: the dock says Druzhe stopped, then goes idle.
    pub async fn stopped(&self, cdp: &dyn CdpTransport, top: Option<&str>) {
        let _ = run(cdp, top, "__bagentOverlay.stopped()").await;
    }

    /// While Druzhe waits for the user (a CAPTCHA): the cursor breathes and `caption` stays
    /// shown; `None` ends it.
    pub async fn waiting(&self, cdp: &dyn CdpTransport, top: Option<&str>, caption: Option<&str>) {
        let op = format!("__bagentOverlay.waiting({})", json!(caption.unwrap_or("")));
        let _ = run(cdp, top, &op).await;
    }
}

/// Presses of the dock's Stop on one page. Only the overlay world has the binding, so a page
/// script can't call it.
pub struct DockStops {
    events: broadcast::Receiver<Event>,
    top: Option<String>,
}

impl DockStops {
    pub fn new(cdp: &dyn CdpTransport, top: Option<&str>) -> Self {
        Self {
            events: cdp.events(),
            top: top.map(str::to_string),
        }
    }

    /// Waits for the next press; false once the transport is gone.
    pub async fn next(&mut self) -> bool {
        loop {
            match self.events.recv().await {
                Ok(e) => {
                    if e.method == "Runtime.bindingCalled"
                        && e.params["name"] == STOP_BINDING
                        && e.session_id == self.top
                    {
                        return true;
                    }
                }
                Err(broadcast::error::RecvError::Lagged(_)) => {}
                Err(broadcast::error::RecvError::Closed) => return false,
            }
        }
    }
}

/// Runs `op` in the overlay world of `top`'s current document, installing the overlay first
/// when this document does not have it yet.
async fn run(cdp: &dyn CdpTransport, top: Option<&str>, op: &str) -> Result<Value> {
    let (frame, _) = top_frame(cdp, top).await?;
    let w = cdp
        .send(
            top,
            "Page.createIsolatedWorld",
            json!({"frameId": frame, "worldName": WORLD}),
        )
        .await?;
    let r = cdp
        .send(
            top,
            "Runtime.evaluate",
            json!({"expression": format!("{SCRIPT}\n{op}"), "contextId": w["executionContextId"],
                   "returnByValue": true}),
        )
        .await?;
    Ok(r["result"]["value"].clone())
}

/// Top-level viewport bounding box of `node`'s content quads after scrolling it into view, as
/// overlay JSON. Out-of-process frames report their own viewport, so their iframe offsets are
/// added.
async fn rect(cdp: &dyn CdpTransport, frames: &Frames, node: &ResolvedNode) -> Option<Value> {
    let s = node.session.as_deref();
    let bid = json!({ "backendNodeId": node.backend_node_id });
    let _ = cdp.send(s, "DOM.scrollIntoViewIfNeeded", bid.clone()).await;
    let q = cdp.send(s, "DOM.getContentQuads", bid).await.ok()?;
    let pts: Vec<f64> = q["quads"]
        .as_array()?
        .iter()
        .flat_map(|q| q.as_array().into_iter().flatten().filter_map(Value::as_f64))
        .collect();
    let (xs, ys): (Vec<f64>, Vec<f64>) =
        pts.as_chunks::<2>().0.iter().map(|&[x, y]| (x, y)).unzip();
    let min = |v: &[f64]| v.iter().copied().fold(f64::INFINITY, f64::min);
    let max = |v: &[f64]| v.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let (x, y) = (min(&xs), min(&ys));
    let (w, h) = (max(&xs) - x, max(&ys) - y);
    let (ox, oy) = frame_offset(cdp, frames, node.session.as_deref())
        .await
        .ok()?;
    let (x, y) = (x + ox as f64, y + oy as f64);
    (w > 0.0 && h > 0.0).then(|| json!({"x": x, "y": y, "w": w, "h": h}))
}

/// The step text for `action` on a target called `name`. Never contains typed values, selected
/// options, file paths or URL paths; vault placeholders (`{{profile.key}}`) are shown by name.
pub fn caption(action: &Action, name: Option<&str>) -> String {
    let typed = |text: &str| match placeholders(text).as_slice() {
        [] => "Typing".to_string(),
        p => format!("Typing {}", p.join(" ")),
    };
    let (verb, prep) = match action {
        Action::Navigate { url } => return format!("Opening {}", host(url).unwrap_or("page")),
        Action::Press { key } => return format!("Pressing {key}"),
        Action::Wait { .. } => return "Waiting".into(),
        Action::OpenTab { url, .. } => {
            return format!("Opening {} in a new tab", host(url).unwrap_or("page"));
        }
        Action::SwitchTab { .. } => return "Switching tab".into(),
        Action::CloseTab { .. } => return "Closing tab".into(),
        Action::Click { .. } => ("Clicking".into(), ""),
        Action::Fill { value: t, .. } | Action::Type { text: t, .. } => (typed(t), " in"),
        Action::Select { .. } => ("Choosing".into(), " in"),
        Action::Check { checked: true, .. } => ("Checking".into(), ""),
        Action::Check { checked: false, .. } => ("Unchecking".into(), ""),
        Action::Upload { .. } => ("Uploading a file".into(), " to"),
        Action::Scroll { .. } => ("Scrolling".into(), ""),
    };
    match name.map(str::trim).filter(|n| !n.is_empty()) {
        Some(n) => format!("{verb}{prep} {}", cut(n)),
        None => verb,
    }
}

/// `{{profile.key}}` placeholders in `text`, normalized without inner whitespace.
fn placeholders(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(start) = rest.find("{{") {
        let Some(len) = rest[start..].find("}}") else {
            break;
        };
        let key = rest[start + 2..start + len].trim();
        if key.starts_with("profile.") {
            out.push(format!("{{{{{key}}}}}"));
        }
        rest = &rest[start + len + 2..];
    }
    out
}

/// Host of an http(s) URL, without credentials.
fn host(url: &str) -> Option<&str> {
    let rest = url.split_once("://")?.1;
    let auth = rest.split(['/', '?', '#']).next()?;
    let h = auth.rsplit('@').next()?;
    (!h.is_empty()).then_some(h)
}

fn cut(s: &str) -> String {
    match s.char_indices().nth(CAPTION_NAME_MAX) {
        Some((i, _)) => format!("{}…", &s[..i]),
        None => s.to_string(),
    }
}

/// A human name for an action's target: its ref's accessible name or the locator's name, label
/// or nearby text. CSS and XPath are not names.
pub fn target_name(refs: &RefMap, target: Option<&Target>) -> Option<String> {
    match target? {
        Target::Ref(r) => refs.get(*r).map(|e| e.name.clone()),
        Target::Locator(l) => l.name.clone().or(l.label.clone()).or(l.text_near.clone()),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;
    use crate::CdpBrowser;
    use crate::act::fake::Fake;
    use bagent_core::{Browser, Error, Locator, Ref, WaitCond};

    /// A page with one button (backend id 5) at quad (10..30, 10..20).
    fn page() -> Arc<Fake> {
        Arc::new(Fake::new(|_, m, p| answer(m, p)))
    }

    /// How that page answers `m`.
    fn answer(m: &str, p: &Value) -> Result<Value> {
        match m {
            "Page.getFrameTree" => Ok(
                json!({"frameTree": {"frame": {"id": "TOP", "url": "https://a.test/", "loaderId": "L"}}}),
            ),
            "Page.addScriptToEvaluateOnNewDocument" => Ok(json!({"identifier": "S7"})),
            "Page.createIsolatedWorld" => Ok(json!({"executionContextId": 42})),
            "Runtime.evaluate" if p["expression"] == "location.href" => {
                Ok(json!({"result": {"value": "https://a.test/"}}))
            }
            "Runtime.evaluate" if p.get("contextId").is_none() => {
                Ok(json!({"result": {"objectId": "btn"}}))
            }
            "Accessibility.queryAXTree" => Ok(json!({"nodes": [{"backendDOMNodeId": 5}]})),
            "DOM.resolveNode" => Ok(json!({"object": {"objectId": "btn"}})),
            "DOM.getContentQuads" => Ok(json!({"quads": [[10, 10, 30, 10, 30, 20, 10, 20]]})),
            "DOM.getNodeForLocation" => Ok(json!({"backendNodeId": 5})),
            "DOM.getBoxModel" => {
                Ok(json!({"model": {"content": [100, 200, 400, 200, 400, 500, 100, 500]}}))
            }
            _ => Ok(json!({})),
        }
    }

    /// Overlay calls (expressions run in the overlay world), in order, with the input events
    /// between them as `input:<type>`.
    fn overlay_log(f: &Fake) -> Vec<String> {
        f.log
            .lock()
            .unwrap()
            .iter()
            .filter_map(|(_, m, p)| match m.as_str() {
                "Runtime.evaluate" if p["contextId"] == 42 => {
                    let e = p["expression"].as_str().unwrap();
                    Some(e.rsplit_once("\n").map_or(e, |(_, op)| op).to_string())
                }
                "Input.dispatchMouseEvent" => Some(format!("input:{}", p["type"].as_str()?)),
                _ => None,
            })
            .collect()
    }

    #[tokio::test]
    async fn enable_injects_per_document_in_an_isolated_world() {
        let f = page();
        let o = Overlay::enable(f.as_ref(), Some("T")).await.unwrap();
        let add = &f.calls("Page.addScriptToEvaluateOnNewDocument")[0].1;
        assert_eq!(add["worldName"], WORLD);
        assert!(
            add["source"]
                .as_str()
                .unwrap()
                .contains("attachShadow({ mode: 'closed' })")
        );
        let world = &f.calls("Page.createIsolatedWorld")[0].1;
        assert_eq!(
            (&world["frameId"], &world["worldName"]),
            (&json!("TOP"), &json!(WORLD))
        );
        assert_eq!(overlay_log(&f).len(), 1);
        let bind = &f.calls("Runtime.addBinding")[0].1;
        assert_eq!(
            (&bind["name"], &bind["executionContextName"]),
            (&json!(STOP_BINDING), &json!(WORLD))
        );

        o.disable(f.as_ref(), Some("T")).await.unwrap();
        assert_eq!(f.calls("Runtime.removeBinding")[0].1["name"], STOP_BINDING);
        let rm = &f.calls("Page.removeScriptToEvaluateOnNewDocument")[0].1;
        assert_eq!(rm["identifier"], "S7");
        assert!(overlay_log(&f).last().unwrap().contains(".remove()"));
    }

    #[tokio::test]
    async fn dock_stops_are_the_binding_on_this_page_only() {
        let f = page();
        let mut stops = DockStops::new(f.as_ref(), Some("T"));
        let ev = |session: &str, name: &str| Event {
            session_id: Some(session.into()),
            method: "Runtime.bindingCalled".into(),
            params: json!({"name": name, "payload": "stop", "executionContextId": 9}),
        };
        f.events.send(ev("OTHER", STOP_BINDING)).unwrap();
        f.events.send(ev("T", "somethingElse")).unwrap();
        f.events.send(ev("T", STOP_BINDING)).unwrap();
        assert!(stops.next().await);
        assert!(stops.events.is_empty());
    }

    #[tokio::test]
    async fn click_highlights_and_moves_the_cursor_before_input() {
        let f = page();
        let b = CdpBrowser::attach(f.clone(), Some("T")).await.unwrap();
        b.set_overlay(true).await.unwrap();
        b.act(&Action::Click {
            target: Locator::role("button", "Go").into(),
        })
        .await
        .unwrap();
        let log = overlay_log(&f);
        let point = log.iter().position(|l| l.contains(".point(")).unwrap();
        assert!(
            log[point].contains(r#"{"h":10.0,"w":20.0,"x":10.0,"y":10.0}"#),
            "{}",
            log[point]
        );
        assert!(log[point].contains(r#""Clicking Go""#));
        assert_eq!(log[point + 1], "input:mouseMoved");
        assert_eq!(log[point + 3], "input:mouseReleased");
        assert!(log[point + 4].contains(".ripple()"));
    }

    #[tokio::test]
    async fn a_failed_first_install_still_turns_the_overlay_on() {
        let worlds = AtomicUsize::new(0);
        // The tab swaps documents under the first install, as a tab still loading does.
        let f = Arc::new(Fake::new(move |_, m, p| {
            if m == "Page.createIsolatedWorld" && worlds.fetch_add(1, Ordering::SeqCst) == 0 {
                return Err(Error::Other("Cannot find context".into()));
            }
            answer(m, p)
        }));
        let b = CdpBrowser::attach(f.clone(), Some("T")).await.unwrap();
        b.set_overlay(true).await.unwrap();
        b.act(&Action::Click {
            target: Locator::role("button", "Go").into(),
        })
        .await
        .unwrap();
        assert!(overlay_log(&f).iter().any(|l| l.contains(".point(")));
    }

    #[tokio::test]
    async fn actions_without_target_only_set_the_caption() {
        let f = page();
        let b = CdpBrowser::attach(f.clone(), Some("T")).await.unwrap();
        b.set_overlay(true).await.unwrap();
        b.act(&Action::Press { key: "Tab".into() }).await.unwrap();
        assert!(
            overlay_log(&f)
                .last()
                .unwrap()
                .contains(r#".say("Pressing Tab")"#)
        );
    }

    #[tokio::test]
    async fn off_by_default_and_removed_when_turned_off() {
        let f = page();
        let b = CdpBrowser::attach(f.clone(), Some("T")).await.unwrap();
        b.act(&Action::Press { key: "Tab".into() }).await.unwrap();
        assert!(f.calls("Page.createIsolatedWorld").is_empty());
        b.set_overlay(true).await.unwrap();
        b.set_overlay(true).await.unwrap();
        assert_eq!(f.calls("Page.addScriptToEvaluateOnNewDocument").len(), 1);
        b.set_overlay(false).await.unwrap();
        assert_eq!(f.calls("Page.removeScriptToEvaluateOnNewDocument").len(), 1);
        let n = f.log.lock().unwrap().len();
        b.act(&Action::Press { key: "Tab".into() }).await.unwrap();
        assert!(
            f.log.lock().unwrap()[n..]
                .iter()
                .all(|(_, m, _)| m != "Page.createIsolatedWorld")
        );
    }

    #[tokio::test]
    async fn oopif_targets_get_a_box_offset_by_their_iframe() {
        let f = page();
        let o = Overlay::enable(f.as_ref(), Some("T")).await.unwrap();
        let n = ResolvedNode {
            session: Some("S1".into()),
            backend_node_id: 5,
            object_id: "x".into(),
        };
        let mut frames = Frames::new(Some("T"));
        frames.oopifs.insert(
            "S1".into(),
            crate::act::Oopif {
                parent: Some("T".into()),
                frame_id: "F1".into(),
            },
        );
        o.before(f.as_ref(), &frames, Some(&n), "Clicking Go").await;
        let last = overlay_log(&f).last().unwrap().clone();
        // Quad (10..30, 10..20) inside an iframe whose content box starts at (100, 200).
        assert!(
            last.contains(r#".point({"h":10.0,"w":20.0,"x":110.0,"y":210.0}"#),
            "{last}"
        );
    }

    #[tokio::test]
    async fn detached_oopif_targets_get_the_caption_only() {
        let f = page();
        let o = Overlay::enable(f.as_ref(), Some("T")).await.unwrap();
        let n = ResolvedNode {
            session: Some("GONE".into()),
            backend_node_id: 5,
            object_id: "x".into(),
        };
        o.before(f.as_ref(), &Frames::new(Some("T")), Some(&n), "Clicking Go")
            .await;
        assert!(overlay_log(&f).last().unwrap().contains(".say("));
    }

    fn fill(value: &str) -> Action {
        Action::Fill {
            target: Ref(1).into(),
            value: value.into(),
        }
    }

    #[test]
    fn captions_name_the_step_and_target() {
        let click = Action::Click {
            target: Ref(1).into(),
        };
        assert_eq!(caption(&click, Some("Submit")), "Clicking Submit");
        assert_eq!(caption(&click, None), "Clicking");
        assert_eq!(
            caption(
                &Action::Press {
                    key: "Enter".into()
                },
                None
            ),
            "Pressing Enter"
        );
        assert_eq!(
            caption(
                &Action::Wait {
                    cond: WaitCond::Load
                },
                None
            ),
            "Waiting"
        );
    }

    #[test]
    fn captions_never_show_values() {
        let c = caption(&fill("hunter2"), Some("Password"));
        assert_eq!(c, "Typing in Password");
        let t = Action::Type {
            target: Ref(1).into(),
            text: "s3cret".into(),
        };
        assert!(!caption(&t, Some("Bio")).contains("s3cret"));
        let sel = Action::Select {
            target: Ref(1).into(),
            values: vec!["Canada".into()],
        };
        assert!(!caption(&sel, Some("Country")).contains("Canada"));
        let up = Action::Upload {
            target: Ref(1).into(),
            paths: vec!["/home/me/cv.pdf".into()],
        };
        assert!(!caption(&up, Some("Resume")).contains("cv.pdf"));
    }

    #[test]
    fn captions_show_placeholder_names() {
        assert_eq!(
            caption(&fill("{{profile.email}}"), Some("Email")),
            "Typing {{profile.email}} in Email"
        );
        assert_eq!(
            caption(&fill("{{ profile.first }} {{profile.last}}"), None),
            "Typing {{profile.first}} {{profile.last}}"
        );
    }

    #[test]
    fn navigate_caption_shows_only_the_host() {
        let nav = |u: &str| Action::Navigate { url: u.into() };
        assert_eq!(
            caption(
                &nav("https://user:pw@jobs.example.com/apply?token=abc"),
                None
            ),
            "Opening jobs.example.com"
        );
        assert_eq!(caption(&nav("about:blank"), None), "Opening page");
    }

    #[test]
    fn long_names_are_cut() {
        let c = caption(
            &Action::Click {
                target: Ref(1).into(),
            },
            Some(&"x".repeat(100)),
        );
        assert_eq!(c.chars().count(), "Clicking ".len() + CAPTION_NAME_MAX + 1);
        assert!(c.ends_with('…'));
    }

    #[test]
    fn target_names_come_from_locators() {
        let refs = RefMap::new();
        let l = |l: Locator| Some(Target::Locator(l));
        assert_eq!(
            target_name(&refs, l(Locator::role("button", "Go")).as_ref()).as_deref(),
            Some("Go")
        );
        let label = Locator {
            label: Some("Email".into()),
            ..Default::default()
        };
        assert_eq!(
            target_name(&refs, l(label).as_ref()).as_deref(),
            Some("Email")
        );
        assert_eq!(target_name(&refs, l(Locator::css("#x")).as_ref()), None);
        assert_eq!(target_name(&refs, Some(&Ref(9).into())), None);
    }
}
