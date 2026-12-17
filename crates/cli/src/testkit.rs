//! Test doubles shared by the cli unit tests.

use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use async_trait::async_trait;
use bagent_core::{
    ActOutcome, Action, Browser, Confirm, ConfirmRequest, Decision, Element, Error, Hold,
    Postcondition, Ref, RefInfo, Result, Sending, Snapshot, SnapshotOpts, Target, WaitCond,
};

use crate::lock;

/// Records actions; snapshots a page with a "Next" button @e1 and a "Submit" button @e2,
/// and describes those two (by ref, or by a locator naming them) as the live elements.
#[derive(Default)]
pub struct FakeBrowser {
    pub acts: Mutex<Vec<Action>>,
    pub snapshots: AtomicUsize,
    pub url: Mutex<String>,
    /// Snapshots show a reCAPTCHA widget while set.
    pub captcha: std::sync::atomic::AtomicBool,
    /// Set: acts are held, and each sends one POST here that the hold must approve.
    pub sends_to: Mutex<Option<String>>,
    /// The options of the last snapshot.
    pub last_opts: Mutex<Option<SnapshotOpts>>,
}

impl FakeBrowser {
    pub fn new(url: &str) -> Self {
        Self {
            url: Mutex::new(url.into()),
            ..Self::default()
        }
    }
}

pub fn page_snapshot(url: &str) -> Snapshot {
    let info = |n, name: &str| RefInfo {
        r#ref: Ref(n),
        role: "button".into(),
        name: name.into(),
        frame_id: None,
    };
    Snapshot {
        url: url.into(),
        title: "Form".into(),
        text: "- button \"Next\" [ref=e1]\n- button \"Submit\" [ref=e2]".into(),
        refs: vec![info(1, "Next"), info(2, "Submit")],
    }
}

#[async_trait]
impl Browser for FakeBrowser {
    async fn snapshot(&self, opts: &SnapshotOpts) -> Result<Snapshot> {
        self.snapshots.fetch_add(1, Ordering::SeqCst);
        *lock(&self.last_opts) = Some(opts.clone());
        let mut s = page_snapshot(&lock(&self.url));
        if opts.form {
            s.text = "- button \"Next\" [ref=e1]\n- submit \"Submit\" [ref=e2]".into();
        }
        if self.captcha.load(Ordering::SeqCst) {
            s.text.push_str("\n- iframe \"reCAPTCHA\" [ref=e3]");
        }
        Ok(s)
    }
    async fn act(&self, a: &Action) -> Result<ActOutcome> {
        lock(&self.acts).push(a.clone());
        if let Action::Navigate { url } = a {
            *lock(&self.url) = url.clone();
        }
        Ok(ActOutcome {
            effects: Default::default(),
            url: lock(&self.url).clone(),
            navigated: matches!(a, Action::Navigate { .. }),
            note: matches!(
                a,
                Action::Wait {
                    cond: WaitCond::Idle
                }
            )
            .then(|| "network still busy after 3s; continued".into()),
        })
    }
    async fn act_holding(&self, a: &Action, hold: &dyn Hold) -> Result<Option<ActOutcome>> {
        let Some(url) = lock(&self.sends_to).clone() else {
            return Ok(None);
        };
        hold.starting()?;
        let s = Sending {
            method: "POST".into(),
            url,
            fields: vec![],
            truncated: false,
        };
        if hold.approve(&s).await? == Decision::Deny {
            return Err(Error::Denied("user denied the POST".into()));
        }
        let mut out = self.act(a).await?;
        out.effects.mutations = vec![format!("POST {}", s.url)];
        Ok(Some(out))
    }
    async fn describe(&self, t: Option<&Target>) -> Result<Option<Element>> {
        let snap = page_snapshot("");
        let info = match t {
            Some(Target::Ref(r)) => snap.get(*r).cloned(),
            Some(Target::Locator(l)) => snap
                .refs
                .iter()
                .find(|i| l.name.as_ref().or(l.label.as_ref()) == Some(&i.name))
                .cloned(),
            None => None,
        };
        Ok(info.map(|i| Element {
            role: i.role,
            name: i.name,
            tag: "button".into(),
            ..Element::default()
        }))
    }
    async fn read_text(&self, _: Option<&Target>) -> Result<String> {
        Ok("Hello page".into())
    }
    async fn url(&self) -> Result<String> {
        Ok(lock(&self.url).clone())
    }
    async fn check(&self, _: &Postcondition) -> Result<bool> {
        Ok(true)
    }
}

pub struct Fixed(pub Decision, pub AtomicUsize);

#[async_trait]
impl Confirm for Fixed {
    async fn confirm(&self, _: &ConfirmRequest) -> Result<Decision> {
        self.1.fetch_add(1, Ordering::SeqCst);
        Ok(self.0)
    }
}

/// Fresh dir per call; tests in different modules may share a `name`.
pub fn temp_dir(name: &str) -> PathBuf {
    static N: AtomicUsize = AtomicUsize::new(0);
    let n = N.fetch_add(1, Ordering::SeqCst);
    let d = std::env::temp_dir().join(format!("bagent-cli-{name}-{}-{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// Audit lines, without the attempt line each action writes before it runs.
pub fn audit_lines(path: &std::path::Path) -> Vec<serde_json::Value> {
    std::fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .map(|l| serde_json::from_str::<serde_json::Value>(l).unwrap())
        .filter(|v| v["attempt"] != true)
        .collect()
}
