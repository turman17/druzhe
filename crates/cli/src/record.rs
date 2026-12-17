//! Screencast fan-out and run recordings. `Live` runs `Page.startScreencast` on the attached tab
//! only while someone holds a `Viewer` (a dashboard live view or a `Recording`), and follows tab
//! switches. A `Recording` samples the frames into a GIF at `data_dir/recordings/<run>.gif`.

use std::fs::File;
use std::io::BufWriter;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, mpsc as std_mpsc};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use async_trait::async_trait;
use bagent_cdp::CdpTransport;
pub use bagent_page::screencast::Frame;
use bagent_page::screencast::{Screencast, ScreencastOpts};
use base64::Engine;
use image::imageops::{self, FilterType};
use tokio::sync::{broadcast, oneshot};
use tokio::task::JoinHandle;

use crate::config::Paths;
use crate::{lock, now_ms};

/// How often `Live` checks whether the attached tab changed (or a failed start can be retried).
const FOLLOW: Duration = Duration::from_secs(1);
/// Frames kept for slow viewers; older ones are skipped, never queued.
const FRAME_BUFFER: usize = 4;
pub const RECORD_FPS: u32 = 6;
pub const RECORD_MAX: Duration = Duration::from_secs(90);
pub const RECORD_MAX_WIDTH: u32 = 960;
/// How long the last GIF frame shows, in centiseconds.
const LAST_FRAME_CS: u16 = 100;

pub type PageTarget = (Arc<dyn CdpTransport>, Option<String>);

/// Where the screencast runs: the attached tab, if any.
#[async_trait]
pub trait Source: Send + Sync {
    async fn target(&self) -> Option<PageTarget>;

    /// [`Self::target`] with the id of its tab, which tags its frames for recordings pinned
    /// to a tab. `None`: the source does not know it.
    async fn cast(&self) -> Option<(PageTarget, Option<String>)> {
        self.target().await.map(|t| (t, None))
    }
}

/// A frame and the tab it came from.
type Tagged = (Frame, Option<String>);

/// The newest frame, when it arrived (unix ms), and its tab.
type Latest = Arc<Mutex<Option<(Frame, u64, Option<String>)>>>;

pub fn recordings_dir(paths: &Paths) -> PathBuf {
    paths.data_dir.join("recordings")
}

/// The GIF of run `id` under `dir`. Ids are file names, so only `[A-Za-z0-9_.-]` without a
/// leading dot are accepted.
pub fn recording_path(dir: &Path, id: &str) -> Result<PathBuf> {
    let ok = !id.is_empty()
        && id.len() <= 128
        && !id.starts_with('.')
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'));
    if !ok {
        bail!("bad run id {id:?}");
    }
    Ok(dir.join(format!("{id}.gif")))
}

struct Users {
    count: usize,
    stop: Option<oneshot::Sender<()>>,
}

pub struct Live {
    src: Arc<dyn Source>,
    dir: PathBuf,
    tx: broadcast::Sender<Frame>,
    /// The same frames tagged with their tab, for recordings.
    tagged: broadcast::Sender<Tagged>,
    latest: Latest,
    users: Mutex<Users>,
    /// Held by a driver for its whole life, so a new one starts only after the old one stopped
    /// its screencast.
    cast: Arc<tokio::sync::Mutex<()>>,
}

/// A subscription to the frames. The screencast runs while at least one exists.
pub struct Viewer {
    pub frames: broadcast::Receiver<Frame>,
    live: Arc<Live>,
}

impl Drop for Viewer {
    fn drop(&mut self) {
        let mut u = lock(&self.live.users);
        u.count -= 1;
        if u.count == 0
            && let Some(stop) = u.stop.take()
        {
            let _ = stop.send(());
        }
    }
}

impl Live {
    /// `dir` is where recordings go (see `recordings_dir`).
    pub fn new(src: Arc<dyn Source>, dir: PathBuf) -> Arc<Self> {
        Arc::new(Self {
            src,
            dir,
            tx: broadcast::channel(FRAME_BUFFER).0,
            tagged: broadcast::channel(FRAME_BUFFER).0,
            latest: Arc::default(),
            users: Mutex::new(Users {
                count: 0,
                stop: None,
            }),
            cast: Arc::default(),
        })
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Starts the screencast if this is the first viewer.
    pub fn subscribe(self: &Arc<Self>) -> Viewer {
        let frames = self.tx.subscribe();
        let mut u = lock(&self.users);
        u.count += 1;
        if u.count == 1 {
            let (stop, stopped) = oneshot::channel();
            u.stop = Some(stop);
            tokio::spawn(drive(
                self.src.clone(),
                (self.tx.clone(), self.tagged.clone()),
                self.latest.clone(),
                self.cast.clone(),
                stopped,
            ));
        }
        Viewer {
            frames,
            live: self.clone(),
        }
    }

    /// The newest frame and when it arrived (unix ms); kept after the screencast stops.
    pub fn latest(&self) -> Option<(Frame, u64)> {
        lock(&self.latest).clone().map(|(f, at, _)| (f, at))
    }

    /// Starts recording run `run_id` to `<dir>/<run_id>.gif`. Recording stops at `stop` or
    /// after `RECORD_MAX`.
    pub fn record(self: &Arc<Self>, run_id: &str) -> Result<Recording> {
        self.record_tab(run_id, None)
    }

    /// [`Self::record`] of tab `tab` only: frames of any other tab the screencast follows
    /// meanwhile are left out. `None`: every frame.
    pub fn record_tab(self: &Arc<Self>, run_id: &str, tab: Option<String>) -> Result<Recording> {
        let path = recording_path(&self.dir, run_id)?;
        std::fs::create_dir_all(&self.dir)
            .with_context(|| format!("create {}", self.dir.display()))?;
        let frames = self.tagged.subscribe();
        let viewer = self.subscribe();
        // A page that is already still sends no new frame, so start from the newest one.
        let seed = lock(&self.latest)
            .clone()
            .filter(|(_, _, t)| tab.is_none() || *t == tab)
            .map(|(f, _, _)| f);
        let (stop, stopped) = oneshot::channel();
        let task = tokio::spawn(record(viewer, (frames, tab), seed, stopped, path.clone()));
        Ok(Recording {
            path,
            stop: Some(stop),
            task,
        })
    }
}

async fn drive(
    src: Arc<dyn Source>,
    (tx, tagged): (broadcast::Sender<Frame>, broadcast::Sender<Tagged>),
    latest: Latest,
    cast: Arc<tokio::sync::Mutex<()>>,
    mut stopped: oneshot::Receiver<()>,
) {
    let _held = cast.lock_owned().await;
    let mut tick = tokio::time::interval(FOLLOW);
    type Key = (usize, Option<String>, Option<String>);
    let mut cur: Option<(Key, Screencast, JoinHandle<()>)> = None;
    loop {
        tokio::select! {
            _ = &mut stopped => break,
            _ = tick.tick() => {
                let t = src.cast().await;
                let key = t.as_ref().map(|((cdp, s), tab)| {
                    (Arc::as_ptr(cdp) as *const () as usize, s.clone(), tab.clone())
                });
                if cur.as_ref().map(|(k, _, _)| k.clone()) == key {
                    continue;
                }
                if let Some((_, old, fwd)) = cur.take() {
                    old.stop().await;
                    fwd.abort();
                }
                let (Some(((cdp, session), tab)), Some(key)) = (t, key) else {
                    continue;
                };
                // Each cast has its own channel, so every frame is tagged with its own tab.
                let own = broadcast::channel(FRAME_BUFFER).0;
                match Screencast::start(cdp, session, ScreencastOpts::default(), own.clone()).await {
                    Ok(s) => {
                        let fwd = tokio::spawn(forward(
                            own.subscribe(),
                            tab,
                            (tx.clone(), tagged.clone()),
                            latest.clone(),
                        ));
                        cur = Some((key, s, fwd));
                    }
                    Err(e) => tracing::debug!("screencast start failed, retrying: {e}"),
                }
            }
        }
    }
    if let Some((_, s, fwd)) = cur {
        s.stop().await;
        fwd.abort();
    }
}

/// Hands one cast's frames on to the viewers, and to recordings tagged with its `tab`.
async fn forward(
    mut frames: broadcast::Receiver<Frame>,
    tab: Option<String>,
    (tx, tagged): (broadcast::Sender<Frame>, broadcast::Sender<Tagged>),
    latest: Latest,
) {
    loop {
        match frames.recv().await {
            Ok(f) => {
                *lock(&latest) = Some((f.clone(), now_ms(), tab.clone()));
                let _ = tx.send(f.clone());
                let _ = tagged.send((f, tab.clone()));
            }
            Err(broadcast::error::RecvError::Lagged(_)) => {}
            Err(broadcast::error::RecvError::Closed) => return,
        }
    }
}

/// A recording in progress.
pub struct Recording {
    path: PathBuf,
    stop: Option<oneshot::Sender<()>>,
    task: JoinHandle<Result<PathBuf>>,
}

impl Recording {
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Stops recording and returns the GIF's path once it is written. Fails when no frame
    /// arrived (e.g. no tab attached).
    pub async fn stop(mut self) -> Result<PathBuf> {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        (&mut self.task).await.context("recording task")?
    }
}

impl Drop for Recording {
    fn drop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
    }
}

/// Samples the newest frame `RECORD_FPS` times a second, so the GIF ends on the page's last
/// state rather than the last sampled one.
async fn record(
    viewer: Viewer,
    (mut frames, pin): (broadcast::Receiver<Tagged>, Option<String>),
    seed: Option<Frame>,
    mut stopped: oneshot::Receiver<()>,
    path: PathBuf,
) -> Result<PathBuf> {
    let (tx, rx) = std_mpsc::channel::<(Frame, Instant)>();
    let enc = tokio::task::spawn_blocking(move || encode(rx, &path));
    let deadline = tokio::time::sleep(RECORD_MAX);
    tokio::pin!(deadline);
    let mut tick = tokio::time::interval(Duration::from_millis(1000 / u64::from(RECORD_FPS)));
    let mut newest = seed;
    loop {
        tokio::select! {
            _ = &mut stopped => break,
            _ = &mut deadline => break,
            _ = tick.tick() => {
                if let Some(f) = newest.take() {
                    let _ = tx.send((f, Instant::now()));
                }
            }
            r = frames.recv() => match r {
                Ok((f, tab)) if pin.is_none() || tab == pin => newest = Some(f),
                Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => {}
                Err(broadcast::error::RecvError::Closed) => break,
            },
        }
    }
    // Frames already delivered show the page's final state.
    loop {
        match frames.try_recv() {
            Ok((f, tab)) if pin.is_none() || tab == pin => newest = Some(f),
            Ok(_) => {}
            Err(broadcast::error::TryRecvError::Lagged(_)) => {}
            Err(_) => break,
        }
    }
    drop(viewer);
    if let Some(f) = newest {
        let _ = tx.send((f, Instant::now()));
    }
    drop(tx);
    enc.await.context("encoder")?
}

fn delay_cs(from: Instant, to: Instant) -> u16 {
    // GIF viewers treat delays under 2cs as 10cs.
    (to.duration_since(from).as_millis() / 10).clamp(2, u128::from(u16::MAX)) as u16
}

struct Gif {
    enc: gif::Encoder<BufWriter<File>>,
    w: u32,
    h: u32,
}

/// Decodes, scales to at most `RECORD_MAX_WIDTH` (every frame to the first one's size) and
/// quantizes each frame. Writes to a `.part` file, renamed when complete.
fn encode(rx: std_mpsc::Receiver<(Frame, Instant)>, path: &Path) -> Result<PathBuf> {
    let part = path.with_extension("gif.part");
    let mut gif: Option<Gif> = None;
    let mut pending: Option<(image::RgbaImage, Instant)> = None;
    let res = (|| -> Result<()> {
        for (f, at) in rx {
            let Ok(img) = decode(&f) else { continue };
            let g = match &mut gif {
                Some(g) => g,
                None => {
                    let (w, h) = (img.width(), img.height());
                    let (w, h) = if w > RECORD_MAX_WIDTH {
                        (
                            RECORD_MAX_WIDTH,
                            (u64::from(h) * u64::from(RECORD_MAX_WIDTH) / u64::from(w)).max(1)
                                as u32,
                        )
                    } else {
                        (w, h)
                    };
                    let file = File::create(&part)
                        .with_context(|| format!("create {}", part.display()))?;
                    let mut enc = gif::Encoder::new(BufWriter::new(file), w as u16, h as u16, &[])?;
                    enc.set_repeat(gif::Repeat::Infinite)?;
                    gif.insert(Gif { enc, w, h })
                }
            };
            let img = if (img.width(), img.height()) == (g.w, g.h) {
                img
            } else {
                imageops::resize(&img, g.w, g.h, FilterType::Triangle)
            };
            if let Some((prev, prev_at)) = pending.take() {
                write_frame(g, prev, delay_cs(prev_at, at))?;
            }
            pending = Some((img, at));
        }
        if let (Some(g), Some((prev, _))) = (&mut gif, pending.take()) {
            write_frame(g, prev, LAST_FRAME_CS)?;
        }
        Ok(())
    })();
    let Some(g) = gif else {
        bail!("no frames recorded; is a tab attached?");
    };
    let finished = res.and_then(|()| {
        g.enc
            .into_inner()
            .map_err(|e| anyhow!(e))?
            .into_inner()
            .map_err(|e| anyhow!(e.into_error()))?;
        Ok(())
    });
    if let Err(e) = finished {
        let _ = std::fs::remove_file(&part);
        return Err(e);
    }
    std::fs::rename(&part, path).with_context(|| format!("write {}", path.display()))?;
    Ok(path.to_path_buf())
}

fn decode(f: &Frame) -> Result<image::RgbaImage> {
    let jpeg = base64::engine::general_purpose::STANDARD.decode(f.jpeg_b64.as_bytes())?;
    Ok(image::load_from_memory_with_format(&jpeg, image::ImageFormat::Jpeg)?.to_rgba8())
}

fn write_frame(g: &mut Gif, img: image::RgbaImage, delay: u16) -> Result<()> {
    let mut px = img.into_raw();
    // Speed 10 is the crate's balance of palette quality and time (~tens of ms per frame).
    let mut frame = gif::Frame::from_rgba_speed(g.w as u16, g.h as u16, &mut px, 10);
    frame.delay = delay;
    g.enc.write_frame(&frame)?;
    Ok(())
}

/// The newest frame as JPEG bytes.
pub fn frame_jpeg(f: &Frame) -> Result<Vec<u8>> {
    Ok(base64::engine::general_purpose::STANDARD.decode(f.jpeg_b64.as_bytes())?)
}

#[cfg(test)]
pub(crate) mod fake {
    //! A scripted tab for screencast tests: a transport that logs methods and a `Source` whose
    //! target the test can swap.

    use super::*;
    use bagent_cdp::Event;
    use serde_json::{Value, json};
    use std::sync::atomic::{AtomicUsize, Ordering};

    pub struct FakeCdp {
        pub events: broadcast::Sender<Event>,
        log: Mutex<Vec<String>>,
    }

    #[async_trait]
    impl CdpTransport for FakeCdp {
        async fn send(
            &self,
            _: Option<&str>,
            method: &str,
            _: Value,
        ) -> bagent_core::Result<Value> {
            lock(&self.log).push(method.to_string());
            Ok(Value::Null)
        }
        fn events(&self) -> broadcast::Receiver<Event> {
            self.events.subscribe()
        }
    }

    impl FakeCdp {
        pub fn count(&self, method: &str) -> usize {
            lock(&self.log).iter().filter(|m| *m == method).count()
        }

        /// Emits a screencast frame on session `S`.
        pub fn frame(&self, n: u64, data: &str) {
            let _ = self.events.send(Event {
                session_id: Some("S".into()),
                method: "Page.screencastFrame".into(),
                params: json!({"data": data, "sessionId": n, "metadata": {"deviceWidth": 1, "deviceHeight": 1, "timestamp": 0}}),
            });
        }
    }

    pub struct Tab {
        pub target: Mutex<Option<PageTarget>>,
        /// The tab id `cast` reports with the target.
        pub id: Mutex<Option<String>>,
        pub asked: AtomicUsize,
    }

    #[async_trait]
    impl Source for Tab {
        async fn target(&self) -> Option<PageTarget> {
            self.asked.fetch_add(1, Ordering::SeqCst);
            lock(&self.target).clone()
        }

        async fn cast(&self) -> Option<(PageTarget, Option<String>)> {
            let id = lock(&self.id).clone();
            self.target().await.map(|t| (t, id))
        }
    }

    pub fn cdp() -> Arc<FakeCdp> {
        Arc::new(FakeCdp {
            events: broadcast::channel(64).0,
            log: Mutex::default(),
        })
    }

    /// A tab attached on session `S` and a `Live` over it recording to `dir`.
    pub fn live(dir: &Path) -> (Arc<FakeCdp>, Arc<Tab>, Arc<Live>) {
        let cdp = cdp();
        let tab = Arc::new(Tab {
            target: Mutex::new(Some((
                cdp.clone() as Arc<dyn CdpTransport>,
                Some("S".into()),
            ))),
            id: Mutex::default(),
            asked: AtomicUsize::new(0),
        });
        let live = Live::new(tab.clone(), dir.to_path_buf());
        (cdp, tab, live)
    }

    /// A solid-color JPEG of `w`x`h`, base64.
    pub fn jpeg(w: u32, h: u32, shade: u8) -> String {
        let img = image::RgbImage::from_pixel(w, h, image::Rgb([shade, 40, 200 - shade / 2]));
        let mut out = std::io::Cursor::new(Vec::new());
        img.write_to(&mut out, image::ImageFormat::Jpeg).unwrap();
        base64::engine::general_purpose::STANDARD.encode(out.into_inner())
    }

    pub async fn until(mut f: impl FnMut() -> bool) {
        for _ in 0..200 {
            if f() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("condition not met in 2s");
    }
}

#[cfg(test)]
mod tests {
    use super::fake::{self, jpeg, until};
    use super::*;
    use std::sync::atomic::Ordering;

    fn setup(dir: &Path) -> (Arc<fake::FakeCdp>, Arc<fake::Tab>, Arc<Live>) {
        fake::live(dir)
    }

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("bagent-rec-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    #[tokio::test]
    async fn screencast_runs_only_while_viewed() {
        let (cdp, _, live) = setup(&tmp("viewed"));
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(cdp.count("Page.startScreencast"), 0);
        let a = live.subscribe();
        let b = live.subscribe();
        until(|| cdp.count("Page.startScreencast") == 1).await;
        drop(a);
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(cdp.count("Page.stopScreencast"), 0);
        drop(b);
        until(|| cdp.count("Page.stopScreencast") == 1).await;
        assert_eq!(cdp.count("Page.startScreencast"), 1);
    }

    #[tokio::test]
    async fn viewers_get_frames_and_latest_is_kept() {
        let (cdp, _, live) = setup(&tmp("frames"));
        let mut v = live.subscribe();
        until(|| cdp.count("Page.startScreencast") == 1).await;
        cdp.frame(1, "/9j/");
        let f = tokio::time::timeout(Duration::from_secs(2), v.frames.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(&*f.jpeg_b64, "/9j/");
        drop(v);
        until(|| live.latest().is_some()).await;
        assert_eq!(&*live.latest().unwrap().0.jpeg_b64, "/9j/");
    }

    #[tokio::test]
    async fn follows_a_tab_switch() {
        let (old, tab, live) = setup(&tmp("switch"));
        let _v = live.subscribe();
        until(|| old.count("Page.startScreencast") == 1).await;
        let new = fake::cdp();
        *lock(&tab.target) = Some((new.clone() as Arc<dyn CdpTransport>, Some("T".into())));
        until(|| new.count("Page.startScreencast") == 1).await;
        assert_eq!(old.count("Page.stopScreencast"), 1);
    }

    #[tokio::test]
    async fn waits_for_a_tab_when_none_is_attached() {
        let (cdp, tab, live) = setup(&tmp("none"));
        let saved = lock(&tab.target).take();
        let _v = live.subscribe();
        until(|| tab.asked.load(Ordering::SeqCst) >= 1).await;
        assert_eq!(cdp.count("Page.startScreencast"), 0);
        *lock(&tab.target) = saved;
        until(|| cdp.count("Page.startScreencast") == 1).await;
    }

    #[tokio::test]
    async fn records_a_scaled_gif_with_several_frames() {
        let dir = tmp("gif");
        let (cdp, _, live) = setup(&dir);
        let rec = live.record("run-1").unwrap();
        until(|| cdp.count("Page.startScreencast") == 1).await;
        for (n, shade) in [10u8, 120, 220].into_iter().enumerate() {
            cdp.frame(n as u64, &jpeg(1200, 100, shade));
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        let path = rec.stop().await.unwrap();
        assert_eq!(path, dir.join("run-1.gif"));
        let mut opts = gif::DecodeOptions::new();
        opts.set_color_output(gif::ColorOutput::Indexed);
        let mut d = opts.read_info(File::open(&path).unwrap()).unwrap();
        assert_eq!((d.width(), d.height()), (960, 80));
        let mut n = 0;
        while d.read_next_frame().unwrap().is_some() {
            n += 1;
        }
        assert_eq!(n, 3);
        until(|| cdp.count("Page.stopScreencast") == 1).await;
    }

    #[tokio::test]
    async fn a_recording_pinned_to_a_tab_keeps_only_that_tabs_frames() {
        let dir = tmp("pinned");
        let (cdp, tab, live) = setup(&dir);
        *lock(&tab.id) = Some("B".into());
        let mine = live.record_tab("mine", Some("A".into())).unwrap();
        until(|| cdp.count("Page.startScreencast") == 1).await;
        cdp.frame(1, &jpeg(16, 16, 10));
        until(|| live.latest().is_some()).await;
        // Tab B's frame is neither recorded nor the first frame of a later recording of A.
        let later = live.record_tab("later", Some("A".into())).unwrap();
        tokio::time::sleep(Duration::from_millis(300)).await;
        let e = later.stop().await.unwrap_err();
        assert!(e.to_string().contains("no frames"), "{e}");
        *lock(&tab.id) = Some("A".into());
        until(|| cdp.count("Page.startScreencast") == 2).await;
        cdp.frame(2, &jpeg(16, 16, 200));
        tokio::time::sleep(Duration::from_millis(300)).await;
        let path = mine.stop().await.unwrap();
        let mut d = gif::DecodeOptions::new()
            .read_info(File::open(&path).unwrap())
            .unwrap();
        let mut n = 0;
        while d.read_next_frame().unwrap().is_some() {
            n += 1;
        }
        assert_eq!(n, 1, "only tab A's frame");
    }

    #[tokio::test]
    async fn recording_with_no_frames_fails_and_leaves_no_file() {
        let dir = tmp("empty");
        let (_, _, live) = setup(&dir);
        let rec = live.record("r").unwrap();
        let err = rec.stop().await.unwrap_err();
        assert!(err.to_string().contains("no frames"), "{err}");
        assert!(!dir.join("r.gif").exists());
        assert!(!dir.join("r.gif.part").exists());
    }

    #[test]
    fn recording_paths_reject_traversal() {
        let d = Path::new("/rec");
        assert_eq!(
            recording_path(d, "run_1.a-b").unwrap(),
            d.join("run_1.a-b.gif")
        );
        for bad in ["", "../x", "a/b", ".hidden", "a\\b", "x y"] {
            assert!(recording_path(d, bad).is_err(), "{bad}");
        }
    }
}
