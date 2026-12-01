//! A `Browser` that applies the guard to every action: vault placeholders resolved at the
//! last moment, origin allowlist, out-of-band confirmation for irreversible actions, and
//! an audit line per action. Live `act` and flow replay both go through it.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use async_trait::async_trait;
use bagent_core::{
    ActOutcome, Action, Browser, Confirm, ConfirmRequest, Decision, Error, Postcondition, Result,
    Snapshot, SnapshotOpts, Step, Target,
};
use bagent_guard::{
    AuditDecision, AuditEntry, AuditLog, OriginAllowlist, Vault, irreversible_reason,
};

pub struct Guarded {
    pub inner: Arc<dyn Browser>,
    pub vault: Arc<Vault>,
    pub allow: OriginAllowlist,
    pub audit: Arc<AuditLog>,
    pub confirm: Arc<dyn Confirm>,
    pub task_id: String,
    /// The daemon's run id, passed on to confirmations so a UI can show the exact run.
    pub run_id: Option<String>,
    /// Set to stop the run: the next snapshot or action fails and confirmations deny.
    cancel: Arc<AtomicBool>,
    /// Classify each action and confirm irreversible ones here. Replay turns this off
    /// because the replayer confirms flagged steps itself, through `Confirm for Guarded`.
    pub classify: bool,
    /// Latest snapshot, for the accessible names of refs.
    pub last: Arc<Mutex<Option<Snapshot>>>,
    /// Set by an approval in `Confirm for Guarded`, consumed by the next action's audit line.
    approved: AtomicBool,
}

impl Guarded {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        inner: Arc<dyn Browser>,
        vault: Arc<Vault>,
        allow: OriginAllowlist,
        audit: Arc<AuditLog>,
        confirm: Arc<dyn Confirm>,
        task_id: impl Into<String>,
        classify: bool,
        last: Arc<Mutex<Option<Snapshot>>>,
    ) -> Self {
        Self {
            inner,
            vault,
            allow,
            audit,
            confirm,
            task_id: task_id.into(),
            classify,
            last,
            run_id: None,
            cancel: Arc::default(),
            approved: AtomicBool::new(false),
        }
    }

    /// Ties this guard to a daemon run that `cancel` can stop between steps.
    pub fn for_run(mut self, run_id: impl Into<String>, cancel: Arc<AtomicBool>) -> Self {
        self.run_id = Some(run_id.into());
        self.cancel = cancel;
        self
    }

    pub fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::SeqCst)
    }

    fn check_cancel(&self) -> Result<()> {
        if self.cancelled() {
            return Err(Error::Denied("run cancelled".into()));
        }
        Ok(())
    }

    fn record(&self, origin: &str, action: &Action, d: AuditDecision, reason: Option<String>) {
        let mut e = AuditEntry::now(&self.task_id, origin, action, d);
        if let Some(r) = reason {
            e = e.with_reason(r);
        }
        // An action must not run unaudited, but by now it already ran; log and go on.
        if let Err(err) = self.audit.record(&e) {
            tracing::error!("audit log: {err}");
        }
    }

    /// The snapshot to name `action`'s ref from, taking a fresh one if the cached one lacks it.
    async fn snapshot_for(&self, action: &Action) -> Result<Option<Snapshot>> {
        let Some(Target::Ref(r)) = action.target() else {
            return Ok(None);
        };
        let cached = lock(&self.last).clone();
        if let Some(s) = cached.filter(|s| s.get(*r).is_some()) {
            return Ok(Some(s));
        }
        Ok(Some(self.snapshot(&SnapshotOpts::default()).await?))
    }

    /// Asks with this guard's task and run filled in (the replayer knows neither). A
    /// cancelled run denies without asking.
    async fn ask(&self, req: &ConfirmRequest) -> Result<Decision> {
        if self.cancelled() {
            return Ok(Decision::Deny);
        }
        let mut req = req.clone();
        req.task_id.clone_from(&self.task_id);
        if req.run_id.is_none() {
            req.run_id.clone_from(&self.run_id);
        }
        self.confirm.confirm(&req).await
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// `scheme://host[:port]`, or the URL unchanged when it has none.
fn origin(url: &str) -> String {
    match url.split_once("://") {
        Some((scheme, rest)) => {
            let host = rest.split(['/', '?', '#']).next().unwrap_or("");
            format!("{scheme}://{host}")
        }
        None => url.to_string(),
    }
}

fn summary(action: &Action, snap: Option<&Snapshot>) -> String {
    let verb = serde_json::to_value(action)
        .ok()
        .and_then(|v| v["action"].as_str().map(String::from))
        .unwrap_or_else(|| "act".into());
    match action.target() {
        Some(Target::Ref(r)) => match snap.and_then(|s| s.get(*r)) {
            Some(i) => format!("{verb} {} {:?}", i.role, i.name),
            None => format!("{verb} {r}"),
        },
        Some(Target::Locator(l)) => {
            let name = [&l.name, &l.label, &l.text_near, &l.css, &l.xpath]
                .into_iter()
                .find_map(|o| o.clone())
                .unwrap_or_default();
            format!("{verb} {name:?}")
        }
        None => verb,
    }
}

#[async_trait]
impl Browser for Guarded {
    async fn snapshot(&self, opts: &SnapshotOpts) -> Result<Snapshot> {
        self.check_cancel()?;
        let s = self.inner.snapshot(opts).await?;
        *lock(&self.last) = Some(s.clone());
        Ok(s)
    }

    async fn act(&self, action: &Action) -> Result<ActOutcome> {
        self.check_cancel()?;
        let url = self.inner.url().await?;
        let origin = origin(&url);
        let resolved = match self.vault.resolve_action(action) {
            Ok(r) => r,
            Err(e) => {
                self.record(&origin, action, AuditDecision::Blocked, Some(e.to_string()));
                return Err(e);
            }
        };
        if let Err(e) = self.allow.check_action(&url, resolved.expose()) {
            self.record(&origin, action, AuditDecision::Blocked, Some(e.to_string()));
            return Err(e);
        }
        let mut decision = if self.approved.swap(false, Ordering::SeqCst) {
            AuditDecision::Approved
        } else {
            AuditDecision::Allowed
        };
        if self.classify {
            let snap = self.snapshot_for(action).await?;
            let step = Step {
                action: action.clone(),
                locators: vec![],
                postcondition: None,
                irreversible: false,
                note: None,
            };
            // No previous step here, so Enter/Space with unknown focus asks (fails closed).
            if let Some(reason) = irreversible_reason(&step, None, snap.as_ref()) {
                let req = ConfirmRequest {
                    summary: summary(action, snap.as_ref()),
                    origin: origin.clone(),
                    reason: reason.clone(),
                    action: action.clone(),
                    run_id: self.run_id.clone(),
                    task_id: self.task_id.clone(),
                };
                if self.ask(&req).await? == Decision::Deny {
                    self.record(&origin, action, AuditDecision::Denied, Some(reason));
                    return Err(Error::Denied(format!("user denied: {}", req.summary)));
                }
                decision = AuditDecision::Approved;
            }
        }
        let out = self.inner.act(resolved.expose()).await;
        let err = out.as_ref().err().map(|e| format!("failed: {e}"));
        self.record(&origin, action, decision, err);
        out
    }

    async fn read_text(&self, scope: Option<&Target>) -> Result<String> {
        self.inner.read_text(scope).await
    }

    async fn url(&self) -> Result<String> {
        self.inner.url().await
    }

    async fn check(&self, cond: &Postcondition) -> Result<bool> {
        self.inner.check(cond).await
    }
}

/// The replayer's confirmations; an approval marks the next action's audit line.
#[async_trait]
impl Confirm for Guarded {
    async fn confirm(&self, req: &ConfirmRequest) -> Result<Decision> {
        let d = self.ask(req).await?;
        self.approved
            .store(d == Decision::Approve, Ordering::SeqCst);
        Ok(d)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use bagent_core::{Ref, RefInfo};
    use std::path::PathBuf;
    use std::sync::atomic::AtomicUsize;

    /// Records actions; snapshots a page with a "Next" button @e1 and a "Submit" button @e2.
    #[derive(Default)]
    pub struct FakeBrowser {
        pub acts: Mutex<Vec<Action>>,
        pub snapshots: AtomicUsize,
        pub url: Mutex<String>,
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
        async fn snapshot(&self, _: &SnapshotOpts) -> Result<Snapshot> {
            self.snapshots.fetch_add(1, Ordering::SeqCst);
            Ok(page_snapshot(&lock(&self.url)))
        }
        async fn act(&self, a: &Action) -> Result<ActOutcome> {
            lock(&self.acts).push(a.clone());
            if let Action::Navigate { url } = a {
                *lock(&self.url) = url.clone();
            }
            Ok(ActOutcome {
                url: lock(&self.url).clone(),
                navigated: matches!(a, Action::Navigate { .. }),
            })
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

    pub fn audit_lines(path: &std::path::Path) -> Vec<serde_json::Value> {
        std::fs::read_to_string(path)
            .unwrap_or_default()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }

    struct Env {
        fake: Arc<FakeBrowser>,
        confirm: Arc<Fixed>,
        g: Guarded,
        audit: PathBuf,
    }

    fn env(name: &str, decision: Decision, allow: &[&str], classify: bool) -> Env {
        let dir = temp_dir(name);
        let audit = dir.join("audit.jsonl");
        let fake = Arc::new(FakeBrowser::new("https://shop.test/cart"));
        let confirm = Arc::new(Fixed(decision, AtomicUsize::new(0)));
        let g = Guarded::new(
            fake.clone(),
            Arc::new(Vault::from_toml("email = \"me@x.test\"").unwrap()),
            OriginAllowlist::new(allow).unwrap(),
            Arc::new(AuditLog::open(&audit).unwrap()),
            confirm.clone(),
            "t1",
            classify,
            Arc::default(),
        );
        Env {
            fake,
            confirm,
            g,
            audit,
        }
    }

    #[tokio::test]
    async fn resolves_vault_for_browser_but_audits_placeholder() {
        let e = env("vault", Decision::Deny, &[], true);
        let a = Action::Fill {
            target: Ref(1).into(),
            value: "{{profile.email}}".into(),
        };
        e.g.act(&a).await.unwrap();
        assert_eq!(
            lock(&e.fake.acts)[0],
            Action::Fill {
                target: Ref(1).into(),
                value: "me@x.test".into()
            }
        );
        let lines = audit_lines(&e.audit);
        assert_eq!(lines[0]["action"]["value"], "{{profile.email}}");
        assert_eq!(lines[0]["decision"], "allowed");
        assert_eq!(lines[0]["origin"], "https://shop.test");
    }

    #[tokio::test]
    async fn allowlist_blocks_navigation_elsewhere() {
        let e = env("allow", Decision::Approve, &["shop.test"], true);
        let a = Action::Navigate {
            url: "https://evil.test/".into(),
        };
        assert!(matches!(e.g.act(&a).await, Err(Error::Denied(_))));
        assert!(lock(&e.fake.acts).is_empty());
        assert_eq!(audit_lines(&e.audit)[0]["decision"], "blocked");
    }

    #[tokio::test]
    async fn irreversible_click_denied_does_not_run() {
        let e = env("deny", Decision::Deny, &[], true);
        let a = Action::Click {
            target: Ref(2).into(),
        };
        assert!(matches!(e.g.act(&a).await, Err(Error::Denied(_))));
        assert!(lock(&e.fake.acts).is_empty());
        assert_eq!(e.confirm.1.load(Ordering::SeqCst), 1);
        assert_eq!(audit_lines(&e.audit)[0]["decision"], "denied");
    }

    #[tokio::test]
    async fn irreversible_click_approved_runs() {
        let e = env("approve", Decision::Approve, &[], true);
        e.g.act(&Action::Click {
            target: Ref(2).into(),
        })
        .await
        .unwrap();
        assert_eq!(lock(&e.fake.acts).len(), 1);
        assert_eq!(audit_lines(&e.audit)[0]["decision"], "approved");
    }

    #[tokio::test]
    async fn plain_click_needs_no_confirmation() {
        let e = env("plain", Decision::Deny, &[], true);
        e.g.act(&Action::Click {
            target: Ref(1).into(),
        })
        .await
        .unwrap();
        assert_eq!(e.confirm.1.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn cached_snapshot_is_reused_for_names() {
        let e = env("cache", Decision::Approve, &[], true);
        e.g.snapshot(&SnapshotOpts::default()).await.unwrap();
        e.g.act(&Action::Click {
            target: Ref(1).into(),
        })
        .await
        .unwrap();
        assert_eq!(e.fake.snapshots.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn replay_mode_audits_approval_from_confirm() {
        let e = env("replay", Decision::Approve, &[], false);
        let req = ConfirmRequest {
            summary: "click".into(),
            origin: "https://shop.test".into(),
            reason: "submit".into(),
            action: Action::Click {
                target: Ref(2).into(),
            },
            run_id: None,
            task_id: String::new(),
        };
        assert_eq!(
            Confirm::confirm(&e.g, &req).await.unwrap(),
            Decision::Approve
        );
        e.g.act(&Action::Click {
            target: Ref(2).into(),
        })
        .await
        .unwrap();
        e.g.act(&Action::Press { key: "Tab".into() }).await.unwrap();
        let lines = audit_lines(&e.audit);
        assert_eq!(lines[0]["decision"], "approved");
        assert_eq!(lines[1]["decision"], "allowed");
        // Replay mode never asks on its own.
        assert_eq!(e.confirm.1.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn origin_of_url() {
        assert_eq!(origin("https://a.test:8443/x?y#z"), "https://a.test:8443");
        assert_eq!(origin("about:blank"), "about:blank");
    }
}
