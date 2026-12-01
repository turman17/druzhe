//! Live JPEG frames of the attached tab via `Page.startScreencast`. Each frame is acked so Chrome
//! sends the next one, which also paces the stream to what the consumer keeps up with.
//! Chrome sends frames only when the page repaints, so a still page gets one captured frame.

use std::sync::Arc;
use std::time::Duration;

use bagent_cdp::{CdpTransport, Event};
use bagent_core::Result;
use serde_json::json;
use tokio::sync::broadcast;
use tokio::task::JoinHandle;

/// How long to wait for the first screencast frame before capturing one.
pub const FIRST_FRAME_WAIT: Duration = Duration::from_millis(500);

/// One screencast frame. The JPEG stays base64 as Chrome sent it: the dashboard forwards it as is
/// and only the recorder and the screenshot endpoint decode it.
#[derive(Debug, Clone, PartialEq)]
pub struct Frame {
    pub jpeg_b64: Arc<str>,
    pub width: u32,
    pub height: u32,
    /// Seconds since the epoch, from the frame metadata.
    pub timestamp: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScreencastOpts {
    pub quality: u8,
    pub max_width: u32,
    pub max_height: u32,
    pub every_nth_frame: u32,
}

impl Default for ScreencastOpts {
    /// Every 2nd frame keeps the live view smooth (~15-30 fps at most) at a fraction of the cost.
    fn default() -> Self {
        Self {
            quality: 60,
            max_width: 1280,
            max_height: 1280,
            every_nth_frame: 2,
        }
    }
}

/// A running screencast on one page session; frames go to the sender given to `start`.
pub struct Screencast {
    cdp: Arc<dyn CdpTransport>,
    session: Option<String>,
    pump: JoinHandle<()>,
}

impl Screencast {
    /// `session` is the page's flat session, or `None` for a transport rooted at the tab (the
    /// extension relay).
    pub async fn start(
        cdp: Arc<dyn CdpTransport>,
        session: Option<String>,
        opts: ScreencastOpts,
        tx: broadcast::Sender<Frame>,
    ) -> Result<Self> {
        // Subscribe first so the first frame cannot slip past.
        let events = cdp.events();
        let pump = tokio::spawn(pump(cdp.clone(), session.clone(), opts, events, tx));
        let params = json!({
            "format": "jpeg",
            "quality": opts.quality,
            "maxWidth": opts.max_width,
            "maxHeight": opts.max_height,
            "everyNthFrame": opts.every_nth_frame,
        });
        if let Err(e) = cdp
            .send(session.as_deref(), "Page.startScreencast", params)
            .await
        {
            pump.abort();
            return Err(e);
        }
        Ok(Self { cdp, session, pump })
    }

    /// Stops the screencast. Best effort: the tab may already be gone.
    pub async fn stop(self) {
        self.pump.abort();
        let _ = self
            .cdp
            .send(self.session.as_deref(), "Page.stopScreencast", json!({}))
            .await;
    }
}

async fn pump(
    cdp: Arc<dyn CdpTransport>,
    session: Option<String>,
    opts: ScreencastOpts,
    mut events: broadcast::Receiver<Event>,
    tx: broadcast::Sender<Frame>,
) {
    let first = tokio::time::sleep(FIRST_FRAME_WAIT);
    tokio::pin!(first);
    let mut seen = false;
    loop {
        let r = tokio::select! {
            r = events.recv() => r,
            _ = &mut first, if !seen => {
                seen = true;
                if let Some(f) = still(cdp.as_ref(), session.as_deref(), opts.quality).await {
                    let _ = tx.send(f);
                }
                continue;
            }
        };
        let e = match r {
            Ok(e) => e,
            // A missed frame was never acked; Chrome resends after its own timeout.
            Err(broadcast::error::RecvError::Lagged(_)) => continue,
            Err(broadcast::error::RecvError::Closed) => return,
        };
        if e.method != "Page.screencastFrame" || e.session_id != session {
            continue;
        }
        let ack = json!({ "sessionId": e.params["sessionId"] });
        let _ = cdp
            .send(session.as_deref(), "Page.screencastFrameAck", ack)
            .await;
        seen = true;
        if let Some(f) = parse_frame(&e) {
            // No receiver is fine.
            let _ = tx.send(f);
        }
    }
}

/// One frame of the viewport via `Page.captureScreenshot`. Best effort.
async fn still(cdp: &dyn CdpTransport, session: Option<&str>, quality: u8) -> Option<Frame> {
    let shot = cdp
        .send(
            session,
            "Page.captureScreenshot",
            json!({"format": "jpeg", "quality": quality}),
        )
        .await
        .ok()?;
    let m = cdp
        .send(session, "Page.getLayoutMetrics", json!({}))
        .await
        .unwrap_or_default();
    let vp = &m["cssVisualViewport"];
    Some(Frame {
        jpeg_b64: shot["data"].as_str()?.into(),
        width: vp["clientWidth"].as_f64().unwrap_or(0.0) as u32,
        height: vp["clientHeight"].as_f64().unwrap_or(0.0) as u32,
        timestamp: std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0.0, |d| d.as_secs_f64()),
    })
}

fn parse_frame(e: &Event) -> Option<Frame> {
    let p = &e.params;
    let m = &p["metadata"];
    Some(Frame {
        jpeg_b64: p["data"].as_str()?.into(),
        width: m["deviceWidth"].as_f64().unwrap_or(0.0) as u32,
        height: m["deviceHeight"].as_f64().unwrap_or(0.0) as u32,
        timestamp: m["timestamp"].as_f64().unwrap_or(0.0),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::act::fake::Fake;
    use serde_json::{Value, json};
    use std::time::Duration;

    fn frame_event(session: Option<&str>, n: u64, data: &str) -> Event {
        Event {
            session_id: session.map(str::to_string),
            method: "Page.screencastFrame".into(),
            params: json!({
                "data": data,
                "sessionId": n,
                "metadata": {"deviceWidth": 800, "deviceHeight": 600, "timestamp": 1.5},
            }),
        }
    }

    async fn next(rx: &mut broadcast::Receiver<Frame>) -> Frame {
        tokio::time::timeout(Duration::from_secs(2), rx.recv())
            .await
            .unwrap()
            .unwrap()
    }

    async fn settle() {
        for _ in 0..10 {
            tokio::task::yield_now().await;
        }
    }

    #[tokio::test]
    async fn starts_with_jpeg_params_on_the_page_session() {
        let cdp = Arc::new(Fake::new(|_, _, _| Ok(Value::Null)));
        let (tx, _) = broadcast::channel(8);
        let _s = Screencast::start(cdp.clone(), Some("S".into()), ScreencastOpts::default(), tx)
            .await
            .unwrap();
        let calls = cdp.calls("Page.startScreencast");
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].0.as_deref(), Some("S"));
        assert_eq!(calls[0].1["format"], "jpeg");
        assert_eq!(calls[0].1["quality"], 60);
        assert_eq!(calls[0].1["maxWidth"], 1280);
    }

    #[tokio::test]
    async fn acks_and_forwards_frames_of_its_session_only() {
        let cdp = Arc::new(Fake::new(|_, _, _| Ok(Value::Null)));
        let (tx, mut rx) = broadcast::channel(8);
        let _s = Screencast::start(cdp.clone(), Some("S".into()), ScreencastOpts::default(), tx)
            .await
            .unwrap();
        cdp.events
            .send(frame_event(Some("other"), 1, "AAAA"))
            .unwrap();
        cdp.events.send(frame_event(Some("S"), 7, "/9j/")).unwrap();
        let f = next(&mut rx).await;
        assert_eq!(&*f.jpeg_b64, "/9j/");
        assert_eq!((f.width, f.height, f.timestamp), (800, 600, 1.5));
        settle().await;
        let acks = cdp.calls("Page.screencastFrameAck");
        assert_eq!(acks.len(), 1);
        assert_eq!(acks[0].0.as_deref(), Some("S"));
        assert_eq!(acks[0].1["sessionId"], 7);
    }

    #[tokio::test]
    async fn root_session_takes_events_without_a_session_id() {
        let cdp = Arc::new(Fake::new(|_, _, _| Ok(Value::Null)));
        let (tx, mut rx) = broadcast::channel(8);
        let _s = Screencast::start(cdp.clone(), None, ScreencastOpts::default(), tx)
            .await
            .unwrap();
        cdp.events.send(frame_event(Some("S"), 1, "AAAA")).unwrap();
        cdp.events.send(frame_event(None, 2, "/9j/")).unwrap();
        assert_eq!(&*next(&mut rx).await.jpeg_b64, "/9j/");
        settle().await;
        assert_eq!(cdp.calls("Page.screencastFrameAck")[0].0, None);
    }

    #[tokio::test]
    async fn a_still_page_gets_one_captured_frame() {
        let cdp = Arc::new(Fake::new(|_, m, _| {
            Ok(match m {
                "Page.captureScreenshot" => json!({"data": "/9j/still"}),
                "Page.getLayoutMetrics" => {
                    json!({"cssVisualViewport": {"clientWidth": 1024.0, "clientHeight": 700.0}})
                }
                _ => Value::Null,
            })
        }));
        let (tx, mut rx) = broadcast::channel(8);
        let _s = Screencast::start(cdp.clone(), Some("S".into()), ScreencastOpts::default(), tx)
            .await
            .unwrap();
        let f = next(&mut rx).await;
        assert_eq!(&*f.jpeg_b64, "/9j/still");
        assert_eq!((f.width, f.height), (1024, 700));
        let shot = cdp.calls("Page.captureScreenshot");
        assert_eq!(shot[0].0.as_deref(), Some("S"));
        assert_eq!(shot[0].1["format"], "jpeg");
    }

    #[tokio::test]
    async fn no_capture_when_frames_arrive() {
        let cdp = Arc::new(Fake::new(|_, _, _| Ok(Value::Null)));
        let (tx, mut rx) = broadcast::channel(8);
        let _s = Screencast::start(cdp.clone(), Some("S".into()), ScreencastOpts::default(), tx)
            .await
            .unwrap();
        cdp.events.send(frame_event(Some("S"), 1, "/9j/")).unwrap();
        next(&mut rx).await;
        tokio::time::sleep(FIRST_FRAME_WAIT * 2).await;
        assert!(cdp.calls("Page.captureScreenshot").is_empty());
    }

    #[tokio::test]
    async fn stop_stops_the_screencast() {
        let cdp = Arc::new(Fake::new(|_, _, _| Ok(Value::Null)));
        let (tx, _) = broadcast::channel(8);
        let s = Screencast::start(cdp.clone(), Some("S".into()), ScreencastOpts::default(), tx)
            .await
            .unwrap();
        s.stop().await;
        assert_eq!(cdp.calls("Page.stopScreencast").len(), 1);
    }

    #[tokio::test]
    async fn start_error_is_returned() {
        let cdp = Arc::new(Fake::new(|_, m, _| {
            if m == "Page.startScreencast" {
                Err(bagent_core::Error::Transport("gone".into()))
            } else {
                Ok(Value::Null)
            }
        }));
        let (tx, _) = broadcast::channel(8);
        assert!(
            Screencast::start(cdp, None, ScreencastOpts::default(), tx)
                .await
                .is_err()
        );
    }
}
