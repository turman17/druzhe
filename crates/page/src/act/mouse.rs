//! Mouse input: click at the center of an element's largest content quad after a hit-test,
//! and wheel or element scrolling. A background tab renders no frames, so its CSS animations
//! never advance: a click there first jumps them to their end, and brings the tab to the front
//! once if the element is still off-screen or covered.

use std::time::Duration;

use bagent_cdp::CdpTransport;
use bagent_core::{Error, Result};
use serde_json::{Value, json};

use super::{ACT_GROUP, Frames, call};
use crate::resolve::ResolvedNode;

/// Returns null when `hit` is the element, inside it (shadow roots and same-process frames
/// included) or inside one of its labels; otherwise a short description of `hit`.
const COVER_JS: &str = r#"function(hit) {
    // A hit on ::before/::after resolves to a CSSPseudoElement, not a Node; use its owner.
    // Duck-typed: a hit inside a same-process iframe is a Node from another realm.
    if (hit.nodeType === undefined) hit = hit.element || null;
    for (let n = hit; n; ) {
        if (n === this) return null;
        n = n.parentNode || n.host || (n.defaultView && n.defaultView.frameElement);
    }
    if (this.labels) for (const l of this.labels) if (l.contains(hit)) return null;
    const el = hit && (hit.nodeType === 1 ? hit : hit.parentElement);
    if (!el) return 'another node';
    const id = el.id ? '#' + el.id : '';
    const cls = typeof el.className === 'string' && el.className.trim()
        ? '.' + el.className.trim().split(/\s+/).slice(0, 2).join('.') : '';
    const text = (el.innerText || '').replace(/\s+/g, ' ').trim().slice(0, 40);
    // A toast, banner or bubble usually carries its own way out: name it.
    let close = '';
    const label = (b) => (b.getAttribute('aria-label') || b.getAttribute('title') || b.innerText || '').trim();
    for (let n = el, d = 0; n && n.querySelectorAll && !close && d < 4; n = n.parentElement, d++) {
        const b = [...n.querySelectorAll('button, [role=button], a')].find((b) =>
            /^(close|dismiss|×|✕|✖|x|got it|no thanks|not now|accept|ok)\b|dismiss|close/i.test(label(b)));
        if (b) close = label(b).replace(/\s+/g, ' ').slice(0, 40);
    }
    return '<' + el.tagName.toLowerCase() + id + cls + '>' + (text ? ' "' + text + '"' : '')
        + (close ? '; it has a "' + close + '" button' : '');
}"#;

/// How long a click waits for a hidden element to get a box.
#[cfg(not(test))]
const VISIBLE_WAIT: Duration = Duration::from_secs(2);
#[cfg(test)]
const VISIBLE_WAIT: Duration = Duration::from_millis(200);

/// Jumps the finite animations of the node's document to their end, if `always` or the
/// document is hidden (a background tab). Returns whether it is hidden.
const FINISH_ANIMATIONS_JS: &str = r#"function(always) {
    const doc = this.ownerDocument || document;
    const hidden = doc.visibilityState === 'hidden';
    if (hidden || always) for (const a of doc.getAnimations()) {
        try {
            if (a.playState === 'running' && isFinite(a.effect.getComputedTiming().endTime)) a.finish();
        } catch (_) {}
    }
    return hidden;
}"#;

/// Resolves after two frames, so work waiting for rendering (animation events, rAF) has run;
/// gives up after a second when nothing renders (a minimized window).
const TWO_FRAMES_JS: &str = r#"function() {
    const w = (this.ownerDocument || document).defaultView;
    return new Promise((done) => {
        w.requestAnimationFrame(() => w.requestAnimationFrame(done));
        w.setTimeout(done, 1000);
    });
}"#;

/// Resolves once the element's box is the same on two frames in a row (it stopped sliding
/// or growing into place), or after 500 ms.
const STABLE_JS: &str = r#"function() {
    const w = (this.ownerDocument || document).defaultView, el = this, start = w.performance.now();
    const box = () => { const r = el.getBoundingClientRect(); return [r.x, r.y, r.width, r.height].join(); };
    return new Promise((done) => {
        let prev = box();
        const frame = () => {
            const now = box();
            if (now === prev || w.performance.now() - start > 500) return done();
            prev = now;
            w.requestAnimationFrame(frame);
        };
        w.requestAnimationFrame(frame);
        w.setTimeout(done, 500);
    });
}"#;

/// Area of a CDP quad `[x1,y1,..,x4,y4]` (shoelace).
fn quad_area(q: &[f64]) -> f64 {
    let mut a = 0.0;
    for i in 0..4 {
        let (x1, y1) = (q[2 * i], q[2 * i + 1]);
        let (x2, y2) = (q[(2 * i + 2) % 8], q[(2 * i + 3) % 8]);
        a += x1 * y2 - x2 * y1;
    }
    (a / 2.0).abs()
}

/// Center of the largest quad with at least one square pixel of area, rounded to pixels.
fn largest_quad_center(quads: &Value) -> Option<(i64, i64)> {
    let quads: Vec<Vec<f64>> = quads
        .as_array()?
        .iter()
        .filter_map(|q| {
            let v: Vec<f64> = q.as_array()?.iter().filter_map(Value::as_f64).collect();
            (v.len() == 8).then_some(v)
        })
        .collect();
    let q = quads
        .iter()
        .filter(|q| quad_area(q) >= 1.0)
        .max_by(|a, b| quad_area(a).total_cmp(&quad_area(b)))?;
    let x = (q[0] + q[2] + q[4] + q[6]) / 4.0;
    let y = (q[1] + q[3] + q[5] + q[7]) / 4.0;
    Some((x.round() as i64, y.round() as i64))
}

/// Offset of `session`'s viewport inside the top-level viewport: the content-box corner of each
/// out-of-process `<iframe>` up the chain. Same-process frames report top-level quads already.
pub(crate) async fn frame_offset(
    cdp: &dyn CdpTransport,
    frames: &Frames,
    session: Option<&str>,
) -> Result<(i64, i64)> {
    let (mut ox, mut oy) = (0.0, 0.0);
    let mut s = session;
    while s != frames.top.as_deref() {
        let o = s.and_then(|s| frames.oopifs.get(s)).ok_or_else(|| {
            Error::NotFound(
                "stale_ref: element is in a frame that is no longer attached; take a new snapshot"
                    .into(),
            )
        })?;
        let owner = cdp
            .send(
                o.parent.as_deref(),
                "DOM.getFrameOwner",
                json!({ "frameId": o.frame_id }),
            )
            .await?;
        let model = cdp
            .send(
                o.parent.as_deref(),
                "DOM.getBoxModel",
                json!({ "backendNodeId": owner["backendNodeId"] }),
            )
            .await?;
        let c = &model["model"]["content"];
        ox += c[0].as_f64().unwrap_or(0.0);
        oy += c[1].as_f64().unwrap_or(0.0);
        s = o.parent.as_deref();
    }
    Ok((ox.round() as i64, oy.round() as i64))
}

/// Scrolls the element into view and returns the top-level viewport point a click would hit,
/// refusing when another element covers it.
pub async fn clickable_point(
    cdp: &dyn CdpTransport,
    frames: &Frames,
    node: &ResolvedNode,
) -> Result<(i64, i64)> {
    let s = node.session.as_deref();
    let bid = node.backend_node_id;
    // Unrendered nodes fail here; getContentQuads below reports that more clearly.
    let _ = cdp
        .send(
            s,
            "DOM.scrollIntoViewIfNeeded",
            json!({ "backendNodeId": bid }),
        )
        .await;
    let no_box = || {
        Error::NotFound(
            "element has no visible box (hidden, display:none or zero size); \
             take a new snapshot or act on a visible element"
                .into(),
        )
    };
    let quads = cdp
        .send(s, "DOM.getContentQuads", json!({ "backendNodeId": bid }))
        .await
        .map_err(|_| no_box())?;
    let (x, y) = largest_quad_center(&quads["quads"]).ok_or_else(no_box)?;

    // Quads are viewport coordinates; the hit-test takes document ones.
    let m = cdp.send(s, "Page.getLayoutMetrics", json!({})).await?;
    let page = |k: &str| m["cssLayoutViewport"][k].as_f64().unwrap_or(0.0).round() as i64;
    let hit = cdp
        .send(
            s,
            "DOM.getNodeForLocation",
            json!({"x": x + page("pageX"), "y": y + page("pageY"),
                   "includeUserAgentShadowDOM": true, "ignorePointerEventsNone": false}),
        )
        .await
        .map_err(|_| {
            Error::NotFound(format!(
                "offscreen: no element at ({x}, {y}); the element is outside the viewport"
            ))
        })?;
    let hit_bid = hit["backendNodeId"].as_i64();
    if hit_bid != Some(bid) {
        let obj = cdp
            .send(
                s,
                "DOM.resolveNode",
                json!({"backendNodeId": hit_bid, "objectGroup": ACT_GROUP}),
            )
            .await?;
        let cover = call(
            cdp,
            node,
            COVER_JS,
            json!([{ "objectId": obj["object"]["objectId"] }]),
        )
        .await?;
        if let Some(desc) = cover.as_str() {
            return Err(Error::Refused(format!(
                "covered: click refused: the element is covered by {desc} at ({x}, {y}); \
                 close or scroll past the overlay, then take a new snapshot"
            )));
        }
    }
    let (ox, oy) = frame_offset(cdp, frames, node.session.as_deref()).await?;
    Ok((x + ox, y + oy))
}

/// Left-clicks the element at its center like a mouse: move, press, release.
pub async fn click(cdp: &dyn CdpTransport, frames: &Frames, node: &ResolvedNode) -> Result<()> {
    let hidden = call(cdp, node, FINISH_ANIMATIONS_JS, json!([{ "value": false }])).await?;
    // Where it stops, not where it passes by (a menu sliding in). A hidden tab draws no frames
    // and has its animations finished above.
    if hidden != true {
        call(cdp, node, STABLE_JS, json!([])).await?;
    }
    // Hidden a moment (fading in, still laid out): wait for its box rather than fail.
    let until = tokio::time::Instant::now() + VISIBLE_WAIT;
    let mut first = clickable_point(cdp, frames, node).await;
    while matches!(&first, Err(Error::NotFound(m)) if m.contains("no visible box"))
        && tokio::time::Instant::now() < until
    {
        tokio::time::sleep(Duration::from_millis(100)).await;
        first = clickable_point(cdp, frames, node).await;
    }
    let (x, y) = match first {
        // What the page does once it renders again (rAF, `transitionend`) may move it.
        Err(e) if hidden == true && !frames.quiet && off_screen_or_covered(&e) => {
            cdp.send(frames.top.as_deref(), "Page.bringToFront", json!({}))
                .await?;
            call(cdp, node, TWO_FRAMES_JS, json!([])).await?;
            call(cdp, node, FINISH_ANIMATIONS_JS, json!([{ "value": true }])).await?;
            call(cdp, node, TWO_FRAMES_JS, json!([])).await?;
            clickable_point(cdp, frames, node).await?
        }
        // Something floating over it (a chat bubble, a sticky bar): from the middle of the
        // window it is usually clear.
        Err(Error::Refused(_)) => {
            call(
                cdp,
                node,
                "function() { this.scrollIntoView({block: 'center', inline: 'center'}); }",
                json!([]),
            )
            .await?;
            call(cdp, node, STABLE_JS, json!([])).await?;
            clickable_point(cdp, frames, node).await?
        }
        r => r?,
    };
    let s = frames.top.as_deref();
    cdp.send(
        s,
        "Input.dispatchMouseEvent",
        json!({"type": "mouseMoved", "x": x, "y": y}),
    )
    .await?;
    for (kind, buttons) in [("mousePressed", 1), ("mouseReleased", 0)] {
        cdp.send(
            s,
            "Input.dispatchMouseEvent",
            json!({"type": kind, "x": x, "y": y, "button": "left", "buttons": buttons, "clickCount": 1}),
        )
        .await?;
    }
    Ok(())
}

fn off_screen_or_covered(e: &Error) -> bool {
    match e {
        Error::Refused(_) => true,
        Error::NotFound(m) => m.contains("outside the viewport"),
        _ => false,
    }
}

/// With a node: scrolls it into view, or scrolls inside it by (dx, dy). Without: turns the
/// mouse wheel by (dx, dy) over the viewport center.
pub async fn scroll(
    cdp: &dyn CdpTransport,
    frames: &Frames,
    node: Option<&ResolvedNode>,
    dx: i32,
    dy: i32,
) -> Result<()> {
    match node {
        Some(n) if dx == 0 && dy == 0 => {
            call(
                cdp,
                n,
                "function() { this.scrollIntoView({block: 'center', inline: 'nearest'}); }",
                json!([]),
            )
            .await?;
        }
        Some(n) => {
            call(
                cdp,
                n,
                "function(dx, dy) { this.scrollBy(dx, dy); }",
                json!([{ "value": dx }, { "value": dy }]),
            )
            .await?;
        }
        None => {
            let m = cdp
                .send(frames.top.as_deref(), "Page.getLayoutMetrics", json!({}))
                .await?;
            let vp = &m["cssLayoutViewport"];
            let x = vp["clientWidth"].as_f64().unwrap_or(0.0) / 2.0;
            let y = vp["clientHeight"].as_f64().unwrap_or(0.0) / 2.0;
            cdp.send(
                frames.top.as_deref(),
                "Input.dispatchMouseEvent",
                json!({"type": "mouseWheel", "x": x, "y": y, "deltaX": dx, "deltaY": dy}),
            )
            .await?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::act::Oopif;
    use crate::act::fake::Fake;
    use std::sync::atomic::{AtomicBool, Ordering::SeqCst};

    fn node(session: &str, bid: i64) -> ResolvedNode {
        ResolvedNode {
            session: Some(session.into()),
            backend_node_id: bid,
            object_id: format!("obj{bid}"),
        }
    }

    #[test]
    fn picks_center_of_largest_quad() {
        let q = json!([[0, 0, 2, 0, 2, 2, 0, 2], [10, 10, 30, 10, 30, 20, 10, 20]]);
        assert_eq!(largest_quad_center(&q), Some((20, 15)));
        assert_eq!(
            largest_quad_center(&json!([[0, 0, 0, 0, 0, 0, 0, 0]])),
            None
        );
        assert_eq!(largest_quad_center(&json!([])), None);
    }

    /// Element 5 at quad (10..30, 10..20); the hit-test returns `hit`.
    fn page(hit: i64, cover: Value) -> Fake {
        Fake::new(move |_, m, _| match m {
            "DOM.getContentQuads" => Ok(json!({"quads": [[10, 10, 30, 10, 30, 20, 10, 20]]})),
            "DOM.getNodeForLocation" => Ok(json!({ "backendNodeId": hit })),
            "DOM.resolveNode" => Ok(json!({"object": {"objectId": "hitobj"}})),
            "Runtime.callFunctionOn" => Ok(json!({"result": {"value": cover}})),
            _ => Ok(json!({})),
        })
    }

    #[tokio::test]
    async fn clicks_center_when_hit_is_the_element() {
        let f = page(5, Value::Null);
        click(&f, &Frames::new(Some("T")), &node("T", 5))
            .await
            .unwrap();
        let ev = f.calls("Input.dispatchMouseEvent");
        let kinds: Vec<_> = ev
            .iter()
            .map(|(_, p)| p["type"].as_str().unwrap())
            .collect();
        assert_eq!(kinds, ["mouseMoved", "mousePressed", "mouseReleased"]);
        assert_eq!(
            (ev[1].1["x"].as_i64(), ev[1].1["y"].as_i64()),
            (Some(20), Some(15))
        );
        // Only the background-tab and stable-box checks: no cover lookup.
        assert_eq!(f.calls("Runtime.callFunctionOn").len(), 2);
        assert!(f.calls("Page.bringToFront").is_empty());
    }

    #[tokio::test]
    async fn hit_test_uses_document_coordinates_but_input_viewport_ones() {
        let f = Fake::new(|_, m, _| match m {
            "DOM.getContentQuads" => Ok(json!({"quads": [[10, 10, 30, 10, 30, 20, 10, 20]]})),
            "Page.getLayoutMetrics" => Ok(json!({"cssLayoutViewport": {"pageX": 0, "pageY": 300}})),
            "DOM.getNodeForLocation" => Ok(json!({"backendNodeId": 5})),
            _ => Ok(json!({})),
        });
        click(&f, &Frames::new(Some("T")), &node("T", 5))
            .await
            .unwrap();
        assert_eq!(f.calls("DOM.getNodeForLocation")[0].1["y"], 315);
        assert_eq!(f.calls("Input.dispatchMouseEvent")[1].1["y"], 15);
    }

    #[tokio::test]
    async fn descendant_hit_is_accepted() {
        let f = page(6, Value::Null);
        click(&f, &Frames::new(Some("T")), &node("T", 5))
            .await
            .unwrap();
        assert_eq!(f.calls("Input.dispatchMouseEvent").len(), 3);
    }

    #[tokio::test]
    async fn covered_element_is_refused_without_input() {
        let f = page(9, json!("<div#overlay> \"Cookies\""));
        let e = click(&f, &Frames::new(Some("T")), &node("T", 5))
            .await
            .unwrap_err()
            .to_string();
        assert!(
            e.starts_with("covered: ") && e.contains("covered by <div#overlay>"),
            "{e}"
        );
        assert!(f.calls("Input.dispatchMouseEvent").is_empty());
    }

    /// A covered element in a tab that is hidden (`hidden`) until it is brought to the front,
    /// after which the hit-test finds the element itself.
    fn background_page(hidden: bool) -> Fake {
        let front = AtomicBool::new(false);
        Fake::new(move |_, m, p| {
            let shown = front.load(SeqCst);
            match m {
                "Page.bringToFront" => {
                    front.store(true, SeqCst);
                    Ok(json!({}))
                }
                "DOM.getContentQuads" => Ok(json!({"quads": [[10, 10, 30, 10, 30, 20, 10, 20]]})),
                "DOM.getNodeForLocation" => Ok(json!({"backendNodeId": if shown { 5 } else { 9 }})),
                "DOM.resolveNode" => Ok(json!({"object": {"objectId": "hitobj"}})),
                "Runtime.callFunctionOn" if p["functionDeclaration"] == FINISH_ANIMATIONS_JS => {
                    Ok(json!({"result": {"value": hidden && !shown}}))
                }
                "Runtime.callFunctionOn" => Ok(json!({"result": {"value": "<div.screen>"}})),
                _ => Ok(json!({})),
            }
        })
    }

    #[tokio::test]
    async fn covered_in_a_background_tab_brings_it_to_the_front_once() {
        let f = background_page(true);
        click(&f, &Frames::new(Some("T")), &node("T", 5))
            .await
            .unwrap();
        assert_eq!(f.calls("Page.bringToFront").len(), 1);
        assert_eq!(f.calls("Input.dispatchMouseEvent").len(), 3);
    }

    #[tokio::test]
    async fn a_quiet_page_never_comes_to_the_front() {
        let f = background_page(true);
        let mut frames = Frames::new(Some("T"));
        frames.quiet = true;
        let e = click(&f, &frames, &node("T", 5))
            .await
            .unwrap_err()
            .to_string();
        assert!(e.contains("covered by <div.screen>"), "{e}");
        assert!(f.calls("Page.bringToFront").is_empty());
    }

    #[tokio::test]
    async fn covered_in_the_front_tab_is_refused_without_switching() {
        let f = background_page(false);
        let e = click(&f, &Frames::new(Some("T")), &node("T", 5))
            .await
            .unwrap_err()
            .to_string();
        assert!(e.contains("covered by <div.screen>"), "{e}");
        assert!(f.calls("Page.bringToFront").is_empty());
    }

    #[tokio::test]
    async fn invisible_element_is_refused() {
        let f = Fake::new(|_, m, _| match m {
            "DOM.getContentQuads" => Ok(json!({"quads": []})),
            _ => Ok(json!({})),
        });
        let e = click(&f, &Frames::new(Some("T")), &node("T", 5))
            .await
            .unwrap_err()
            .to_string();
        assert!(e.contains("no visible box"), "{e}");
    }

    #[tokio::test]
    async fn oopif_click_adds_iframe_offsets_and_inputs_on_top() {
        let f = Fake::new(|s, m, p| match (s, m) {
            (_, "DOM.getContentQuads") => Ok(json!({"quads": [[10, 10, 30, 10, 30, 20, 10, 20]]})),
            (_, "DOM.getNodeForLocation") => Ok(json!({"backendNodeId": 5})),
            (Some("T"), "DOM.getFrameOwner") => {
                assert_eq!(p["frameId"], "F1");
                Ok(json!({"backendNodeId": 77}))
            }
            (Some("T"), "DOM.getBoxModel") => {
                Ok(json!({"model": {"content": [100, 200, 400, 200, 400, 500, 100, 500]}}))
            }
            _ => Ok(json!({})),
        });
        let mut frames = Frames::new(Some("T"));
        frames.oopifs.insert(
            "S1".into(),
            Oopif {
                parent: Some("T".into()),
                frame_id: "F1".into(),
            },
        );
        click(&f, &frames, &node("S1", 5)).await.unwrap();
        let ev = f.calls("Input.dispatchMouseEvent");
        assert_eq!(ev[1].0.as_deref(), Some("T"));
        assert_eq!(
            (ev[1].1["x"].as_i64(), ev[1].1["y"].as_i64()),
            (Some(120), Some(215))
        );
        assert_eq!(
            f.calls("DOM.getNodeForLocation")[0].0.as_deref(),
            Some("S1")
        );
    }

    #[tokio::test]
    async fn wheel_scroll_goes_to_viewport_center() {
        let f = Fake::new(|_, m, _| match m {
            "Page.getLayoutMetrics" => {
                Ok(json!({"cssLayoutViewport": {"clientWidth": 800, "clientHeight": 600}}))
            }
            _ => Ok(json!({})),
        });
        scroll(&f, &Frames::new(Some("T")), None, 0, 300)
            .await
            .unwrap();
        let ev = &f.calls("Input.dispatchMouseEvent")[0].1;
        assert_eq!(
            (ev["x"].as_f64(), ev["y"].as_f64(), ev["deltaY"].as_i64()),
            (Some(400.0), Some(300.0), Some(300))
        );
    }
}
