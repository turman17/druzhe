//! The one guarded `Browser` (ADR 0006) that CLI, MCP, the dashboard and the standalone
//! agent all act through. Per action, in order:
//!
//! 1. Cancel check, then the local-service fence: the dashboard and relay ports on loopback
//!    are never attached, read, acted on or navigated to, so a model can't approve its own
//!    confirmation there.
//! 2. Allowlist (non-http(s) always refused) and vault: placeholders never resolve in a URL.
//! 3. The live element: `Browser::describe` on the target (or the focused element for a key
//!    press) at act time. Classification judges that, never names a caller wrote.
//! 4. A profile key used on a site it is not bound to asks once per (key, site).
//! 5. An irreversible action asks, unless the replayer just confirmed it through
//!    `Confirm for Guarded`.
//! 6. A cancel check (the user may have pressed Stop while a confirmation was open), an
//!    `attempt` audit line, then the action, then its outcome line: a dropped future can
//!    never leave an action that ran unaudited.
//! 7. A confirmed action that errors may still have run (the click went out, the navigation
//!    timed out), so it fails with `Error::may_have_run` and callers never retry it.
//!
//! What comes back (snapshots, text, URLs, element descriptions, errors) has every vault
//! value replaced by its `{{profile.key}}`, so a model never holds a literal secret it could
//! type on another origin.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use bagent_core::{
    ActOutcome, Action, Browser, Confirm, ConfirmRequest, Decision, Element, Error, MAY_HAVE_RUN,
    Postcondition, Result, Snapshot, SnapshotOpts, Target,
};
use url::Url;

use crate::classify::{element_label, live_reason};
use crate::lock;
use crate::untrusted::wrap_untrusted;
use crate::vault::action_placeholders;
use crate::{
    AuditDecision, AuditEntry, AuditLog, CaptchaKind, OriginAllowlist, Vault, VaultGrants,
    detect_captcha,
};

/// The rules for a session: who confirms, which origins, which profile, where to audit.
/// Cheap to clone; [`Guard::wrap`] puts a browser behind it for one task.
#[derive(Clone)]
pub struct Guard {
    confirm: Arc<dyn Confirm>,
    allow: OriginAllowlist,
    vault: Arc<Vault>,
    grants: Arc<VaultGrants>,
    audit: Option<Arc<AuditLog>>,
    /// Loopback ports of our own services (dashboard, relay).
    off_limits: Vec<u16>,
    stop_on_captcha: bool,
    /// Daemon run id and cancel flag every wrapped `Guarded` starts with.
    run: Option<(String, Arc<AtomicBool>)>,
}

impl Guard {
    pub fn new(confirm: Arc<dyn Confirm>) -> Self {
        Self {
            confirm,
            allow: OriginAllowlist::default(),
            vault: Arc::new(Vault::empty()),
            grants: Arc::new(VaultGrants::in_memory()),
            audit: None,
            off_limits: Vec::new(),
            stop_on_captcha: false,
            run: None,
        }
    }

    /// Ties every `Guarded` this wraps to daemon run `run_id`, which `cancel` can stop
    /// between steps.
    pub fn run(mut self, run_id: impl Into<String>, cancel: Arc<AtomicBool>) -> Self {
        self.run = Some((run_id.into(), cancel));
        self
    }

    pub fn allowlist(mut self, allow: OriginAllowlist) -> Self {
        self.allow = allow;
        self
    }

    pub fn vault(mut self, vault: impl Into<Arc<Vault>>) -> Self {
        self.vault = vault.into();
        self
    }

    /// Where approvals of profile keys on unbound sites are remembered.
    pub fn grants(mut self, grants: Arc<VaultGrants>) -> Self {
        self.grants = grants;
        self
    }

    pub fn audit(mut self, log: impl Into<Arc<AuditLog>>) -> Self {
        self.audit = Some(log.into());
        self
    }

    /// Loopback ports the agent must never reach (the dashboard's and the relay's).
    pub fn off_limits(mut self, ports: impl IntoIterator<Item = u16>) -> Self {
        self.off_limits = ports.into_iter().collect();
        self
    }

    /// A snapshot that shows a captcha fails with `Denied` (the standalone agent hands over).
    pub fn stop_on_captcha(mut self, on: bool) -> Self {
        self.stop_on_captcha = on;
        self
    }

    /// True when `url` is one of our own local services.
    pub fn is_off_limits(&self, url: &str) -> bool {
        is_local_service(url, &self.off_limits)
    }

    /// The origin rules for a URL fetched outside the browser (`web_read`): our own services
    /// are off limits, and the allowlist applies.
    pub fn check_url(&self, url: &str) -> Result<()> {
        self.fence(url)?;
        self.allow.check_url(url)
    }

    /// Refuses `url` when it is one of our own local services.
    fn fence(&self, url: &str) -> Result<()> {
        if self.is_off_limits(url) {
            return Err(Error::Denied(
                "the browser-agent dashboard and relay are off limits".into(),
            ));
        }
        Ok(())
    }

    pub fn wrap(&self, inner: Arc<dyn Browser>, task_id: impl Into<String>) -> Guarded {
        Guarded {
            inner,
            guard: self.clone(),
            task_id: task_id.into(),
            run_id: self.run.as_ref().map(|r| r.0.clone()),
            cancel: self.run.as_ref().map(|r| r.1.clone()).unwrap_or_default(),
            approved: AtomicBool::new(false),
            denied: AtomicBool::new(false),
            captcha: Mutex::new(None),
        }
    }
}

/// True when `url` is on a loopback host at one of `ports`.
pub fn is_local_service(url: &str, ports: &[u16]) -> bool {
    let Ok(u) = Url::parse(url) else {
        return false;
    };
    let loopback = match u.host() {
        Some(url::Host::Domain(d)) => {
            let d = d.trim_end_matches('.').to_ascii_lowercase();
            d == "localhost" || d.ends_with(".localhost")
        }
        Some(url::Host::Ipv4(ip)) => ip.is_loopback() || ip.is_unspecified(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback() || ip.is_unspecified(),
        None => false,
    };
    loopback
        && u.port_or_known_default()
            .is_some_and(|p| ports.contains(&p))
}

/// A `Browser` behind the guard for one task. Also the `Confirm` the replayer uses, so an
/// approved step is not asked again and is audited as `approved`.
pub struct Guarded {
    inner: Arc<dyn Browser>,
    guard: Guard,
    pub task_id: String,
    /// The daemon's run id, passed on to confirmations so a UI can show the exact run.
    pub run_id: Option<String>,
    /// Set to stop the run: the next snapshot or action fails and confirmations deny.
    cancel: Arc<AtomicBool>,
    /// Set by an approval in `Confirm for Guarded`, consumed by the next action.
    approved: AtomicBool,
    /// The user denied something in this task.
    denied: AtomicBool,
    captcha: Mutex<Option<CaptchaKind>>,
}

impl Guarded {
    pub fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::SeqCst)
    }

    /// The user denied a confirmation in this task (as opposed to a rule blocking it).
    pub fn user_denied(&self) -> bool {
        self.denied.load(Ordering::SeqCst)
    }

    /// The captcha seen by the last snapshot, if any.
    pub fn captcha(&self) -> Option<CaptchaKind> {
        *lock(&self.captcha)
    }

    fn check_cancel(&self) -> Result<()> {
        if self.cancelled() {
            return Err(Error::Denied("run cancelled".into()));
        }
        Ok(())
    }

    fn fence(&self, url: &str) -> Result<()> {
        self.guard.fence(url)
    }

    fn audit_line(
        &self,
        origin: &str,
        action: &Action,
        decision: AuditDecision,
        reason: Option<String>,
        attempt: bool,
    ) -> Result<()> {
        let Some(log) = &self.guard.audit else {
            return Ok(());
        };
        let mut e = AuditEntry::now(&self.task_id, origin, action, decision);
        e.reason = reason;
        e.attempt = attempt;
        e.run_id.clone_from(&self.run_id);
        log.record(&e)
    }

    /// Audits a rule's refusal and returns it as `Denied`.
    fn refuse(&self, origin: &str, action: &Action, e: Error) -> Error {
        self.log(origin, action, AuditDecision::Blocked, Some(e.to_string()));
        match e {
            Error::Denied(_) => e,
            other => Error::Denied(other.to_string()),
        }
    }

    /// An audit line that can't stop anything any more (refusals, outcomes): log a failure.
    fn log(&self, origin: &str, action: &Action, d: AuditDecision, reason: Option<String>) {
        if let Err(e) = self.audit_line(origin, action, d, reason, false) {
            tracing::error!("audit log: {e}");
        }
    }

    /// Asks with this guard's task and run filled in. A cancelled run denies without asking,
    /// and cancelling while the question is open withdraws it (the pending confirmation is
    /// dropped, see `PendingConfirm::is_withdrawn`) and denies.
    async fn ask(&self, req: &ConfirmRequest) -> Result<Decision> {
        if self.cancelled() {
            return Ok(Decision::Deny);
        }
        let mut req = req.clone();
        req.task_id.clone_from(&self.task_id);
        if req.run_id.is_none() {
            req.run_id.clone_from(&self.run_id);
        }
        let cancelled = async {
            while !self.cancelled() {
                tokio::time::sleep(CANCEL_POLL).await;
            }
        };
        let d = tokio::select! {
            d = self.guard.confirm.confirm(&req) => d?,
            () = cancelled => Decision::Deny,
        };
        // Stop pressed as the answer came in: the run is over either way.
        let d = if self.cancelled() { Decision::Deny } else { d };
        if d == Decision::Deny {
            self.denied.store(true, Ordering::SeqCst);
        }
        Ok(d)
    }

    /// The live element for `action`: its target, or the focused element for a key press
    /// (falling back to what this session last acted on). `Ok(None)`: can't be told. Only
    /// read when it is judged: activations, typing, and values that carry profile keys.
    async fn element(
        &self,
        action: &Action,
        keys: bool,
    ) -> Result<(Option<Element>, Option<Element>)> {
        match action {
            Action::Press { .. } => {
                // Focus in a frame the page can't see into is unknown (asks): the element
                // last acted on is no proxy, a fill in a payment iframe would not update it.
                let focus = match self.inner.describe(None).await {
                    Ok(Some(e)) if !matches!(e.tag.as_str(), "iframe" | "frame") => Some(e),
                    _ => None,
                };
                Ok((None, focus))
            }
            Action::Click { target }
            | Action::Check { target, .. }
            | Action::Type { target, .. } => Ok((self.inner.describe(Some(target)).await?, None)),
            a => match a.target() {
                Some(t) if keys => Ok((self.inner.describe(Some(t)).await?, None)),
                _ => Ok((None, None)),
            },
        }
    }

    /// Acts and says why the action was confirmed, if it was. `Browser::act` drops the why.
    /// Errors and the outcome URL have vault values masked.
    pub async fn act_judged(&self, action: &Action) -> Result<(ActOutcome, Option<String>)> {
        match self.act_unmasked(action).await {
            Ok((mut out, gated)) => {
                out.url = self.guard.vault.mask(&out.url);
                Ok((out, gated))
            }
            Err(e) => Err(self.mask_err(e)),
        }
    }

    async fn act_unmasked(&self, action: &Action) -> Result<(ActOutcome, Option<String>)> {
        // A replay approval covers exactly the next action, even one refused below.
        let replay_approved = self.approved.swap(false, Ordering::SeqCst);
        self.check_cancel()?;
        let url = self.inner.url().await?;
        let page_origin = origin(&url);
        let blocked = |e| self.refuse(&page_origin, action, e);
        self.fence(&url).map_err(blocked)?;
        if let Action::Navigate { url: dest } | Action::OpenTab { url: dest, .. } = action {
            self.fence(dest).map_err(blocked)?;
        }
        let resolved = self.guard.vault.resolve_action(action).map_err(blocked)?;
        self.guard
            .allow
            .check_action(&url, resolved.expose())
            .map_err(blocked)?;
        let keys = action_placeholders(action);
        let (el, focus) = match self.element(action, !keys.is_empty()).await {
            Ok(v) => v,
            Err(e) => {
                // The target does not resolve; acting would fail the same way.
                let why = Some(format!("target not found: {e}"));
                self.log(&page_origin, action, AuditDecision::Blocked, why);
                return Err(e);
            }
        };

        let mut decision = AuditDecision::Allowed;
        // Profile keys bound elsewhere (or nowhere) ask once per site.
        let key_origin = el
            .as_ref()
            .and_then(|e| e.origin.clone())
            .filter(|o| o.contains("://"))
            .unwrap_or_else(|| page_origin.clone());
        for key in keys {
            if self.guard.vault.bound_to(&key, &key_origin)
                || self.guard.grants.has(&key, &key_origin)
            {
                continue;
            }
            let reason = "this profile value is not bound to this site".to_string();
            let req = self.request(
                format!("use profile key {key:?}"),
                &key_origin,
                &reason,
                action,
            );
            if self.ask(&req).await? == Decision::Deny {
                self.log(&page_origin, action, AuditDecision::Denied, Some(reason));
                return Err(Error::Denied(format!(
                    "user denied profile key {key:?} on {key_origin}"
                )));
            }
            if let Err(e) = self.guard.grants.grant(&key, &key_origin) {
                // Approved for now; it is asked again next time.
                tracing::warn!("vault grants: {e}");
            }
            decision = AuditDecision::Approved;
        }

        // Submitting a form the page itself rejects only wastes the user's approval: the
        // missing values have to come from the user.
        let submitter = match action {
            Action::Click { .. } => el.as_ref().filter(|e| e.submits),
            Action::Type { .. } => el.as_ref(),
            Action::Press { .. } => focus.as_ref(),
            _ => None,
        };
        if let Some(e) = submitter.filter(|e| !e.missing.is_empty())
            && live_reason(action, el.as_ref(), focus.as_ref()).is_some()
        {
            return Err(blocked(Error::Denied(format!(
                "not submitted: required fields have no valid value: {}. Ask the user for \
                 these values, fill them, then submit again",
                wrap_untrusted("form", &e.missing.join(", "))
            ))));
        }

        let mut gated = None;
        if replay_approved {
            decision = AuditDecision::Approved;
            gated = Some("confirmed by the replayed step".to_string());
        } else if let Some(reason) = live_reason(action, el.as_ref(), focus.as_ref()) {
            let req = self.request(
                summary(action, el.as_ref().or(focus.as_ref())),
                &page_origin,
                &reason,
                action,
            );
            if self.ask(&req).await? == Decision::Deny {
                self.log(&page_origin, action, AuditDecision::Denied, Some(reason));
                // The summary names a page element: fenced, like all page text.
                return Err(Error::Denied(format!(
                    "user denied: {}",
                    wrap_untrusted("confirmation", &req.summary)
                )));
            }
            decision = AuditDecision::Approved;
            gated = Some(reason);
        }

        // Stop may have been pressed while a question was open.
        if let Err(e) = self.check_cancel() {
            self.log(
                &page_origin,
                action,
                AuditDecision::Blocked,
                Some(e.to_string()),
            );
            return Err(e);
        }
        // Nothing runs unaudited: no attempt line, no action.
        self.audit_line(&page_origin, action, decision.clone(), gated.clone(), true)?;
        let out = self.inner.act(resolved.expose()).await;
        let reason = out.as_ref().err().map(|e| format!("failed: {e}"));
        self.log(&page_origin, action, decision, reason);
        match out {
            Ok(o) => Ok((o, gated)),
            // Refused before anything reached the page: nothing ran, so the host may fix the
            // page (close an overlay) and try again.
            Err(e @ Error::Refused(_)) => Err(e),
            // The action was sent: retrying, healing or asking again could submit twice.
            Err(e) if gated.is_some() => Err(Error::Denied(format!(
                "{MAY_HAVE_RUN} ({}); check the page before doing anything else, do not \
                 retry it",
                error_kind(&e)
            ))),
            Err(e) => Err(e),
        }
    }

    /// `e` with vault values replaced by their placeholders.
    fn mask_err(&self, e: Error) -> Error {
        let m = |s: String| self.guard.vault.mask(&s);
        match e {
            Error::Parse(s) => Error::Parse(m(s)),
            Error::Locator(s) => Error::Locator(m(s)),
            Error::Cdp { code, message } => Error::Cdp {
                code,
                message: m(message),
            },
            Error::Transport(s) => Error::Transport(m(s)),
            Error::Timeout(s) => Error::Timeout(m(s)),
            Error::NotFound(s) => Error::NotFound(m(s)),
            Error::Denied(s) => Error::Denied(m(s)),
            Error::Refused(s) => Error::Refused(m(s)),
            Error::Other(s) => Error::Other(m(s)),
            e @ (Error::Io(_) | Error::Json(_)) => Error::Other(m(e.to_string())),
        }
    }

    fn mask_snapshot(&self, mut s: Snapshot) -> Snapshot {
        let v = &self.guard.vault;
        s.url = v.mask(&s.url);
        s.title = v.mask(&s.title);
        s.text = v.mask(&s.text);
        for r in &mut s.refs {
            r.name = v.mask(&r.name);
        }
        s
    }

    fn request(
        &self,
        summary: String,
        origin: &str,
        reason: &str,
        action: &Action,
    ) -> ConfirmRequest {
        ConfirmRequest {
            learned: None,
            summary,
            origin: origin.into(),
            reason: reason.into(),
            action: action.clone(),
            run_id: self.run_id.clone(),
            task_id: self.task_id.clone(),
        }
    }
}

/// How often an open confirmation looks for a cancelled run.
const CANCEL_POLL: std::time::Duration = std::time::Duration::from_millis(100);

/// What kind of error an action hit, without its message (which may quote the page).
fn error_kind(e: &Error) -> &'static str {
    match e {
        Error::Parse(_) => "parse error",
        Error::Locator(_) => "invalid locator",
        Error::Cdp { .. } => "cdp error",
        Error::Transport(_) => "transport error",
        Error::Timeout(_) => "timed out",
        Error::NotFound(_) => "element not found",
        Error::Denied(_) => "denied",
        Error::Io(_) => "io error",
        Error::Json(_) => "json error",
        Error::Refused(_) => "refused",
        Error::Other(_) => "error",
    }
}

/// `scheme://host[:port]`, or the URL unchanged when it has none.
pub(crate) fn origin(url: &str) -> String {
    match url.split_once("://") {
        Some((scheme, rest)) => {
            let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
            format!("{scheme}://{host}")
        }
        None => url.to_string(),
    }
}

/// e.g. `click button "Submit application"`, for a confirmation prompt; the element is the
/// live one when known, else the target as written.
pub(crate) fn summary(action: &Action, el: Option<&Element>) -> String {
    let verb = serde_json::to_value(action)
        .ok()
        .and_then(|v| v["action"].as_str().map(String::from))
        .unwrap_or_else(|| "act".into());
    if let Action::Press { key } = action {
        return match el {
            Some(e) => format!("press {key:?} on {}", element_label(e)),
            None => format!("press {key:?}"),
        };
    }
    let what = match (el, action.target()) {
        (Some(e), _) => format!("{verb} {}", element_label(e)),
        (None, Some(Target::Ref(r))) => format!("{verb} {r}"),
        (None, Some(Target::Locator(l))) => {
            let name = [&l.name, &l.label, &l.text_near, &l.css, &l.xpath]
                .into_iter()
                .find_map(|o| o.clone())
                .unwrap_or_default();
            format!("{verb} {name:?}")
        }
        (None, None) => verb,
    };
    // The user approves what leaves the machine: name the files (not their directories).
    match action {
        Action::Upload { paths, .. } => {
            let names: Vec<&str> = paths
                .iter()
                .map(|p| p.rsplit('/').next().unwrap_or(p))
                .collect();
            format!("{what}: {}", names.join(", "))
        }
        _ => what,
    }
}

#[async_trait]
impl Browser for Guarded {
    async fn snapshot(&self, opts: &SnapshotOpts) -> Result<Snapshot> {
        self.check_cancel()?;
        self.fence(&self.inner.url().await?)?;
        let snap = self
            .inner
            .snapshot(opts)
            .await
            .map(|s| self.mask_snapshot(s))
            .map_err(|e| self.mask_err(e))?;
        let found = detect_captcha(&snap);
        *lock(&self.captcha) = found;
        match found {
            Some(kind) if self.guard.stop_on_captcha => Err(Error::Denied(format!(
                "captcha ({kind:?}): hand over to the user"
            ))),
            _ => Ok(snap),
        }
    }

    async fn act(&self, action: &Action) -> Result<ActOutcome> {
        self.act_judged(action).await.map(|(o, _)| o)
    }

    async fn act_confirmed(&self, action: &Action) -> Result<(ActOutcome, bool)> {
        self.act_judged(action)
            .await
            .map(|(o, gated)| (o, gated.is_some()))
    }

    async fn describe(&self, target: Option<&Target>) -> Result<Option<Element>> {
        self.fence(&self.inner.url().await?)?;
        let v = &self.guard.vault;
        match self.inner.describe(target).await {
            Ok(e) => Ok(e.map(|mut e| {
                e.name = v.mask(&e.name);
                e.text = v.mask(&e.text);
                e
            })),
            Err(e) => Err(self.mask_err(e)),
        }
    }

    async fn read_text(&self, scope: Option<&Target>) -> Result<String> {
        self.fence(&self.inner.url().await?)?;
        match self.inner.read_text(scope).await {
            Ok(t) => Ok(self.guard.vault.mask(&t)),
            Err(e) => Err(self.mask_err(e)),
        }
    }

    async fn url(&self) -> Result<String> {
        self.inner.url().await.map(|u| self.guard.vault.mask(&u))
    }

    async fn check(&self, cond: &Postcondition) -> Result<bool> {
        self.fence(&self.inner.url().await?)?;
        self.inner
            .check(&resolve_cond(&self.guard.vault, cond)?)
            .await
            .map_err(|e| self.mask_err(e))
    }
}

/// Postconditions may name profile values (`ValueEquals` on a filled field).
fn resolve_cond(vault: &Vault, c: &Postcondition) -> Result<Postcondition> {
    let r = |s: &str| vault.resolve_str(s).map(|v| v.expose().clone());
    Ok(match c {
        Postcondition::TextContains { target, text } => Postcondition::TextContains {
            target: target.clone(),
            text: r(text)?,
        },
        Postcondition::ValueEquals { target, value } => Postcondition::ValueEquals {
            target: target.clone(),
            value: r(value)?,
        },
        Postcondition::Any(cs) => Postcondition::Any(
            cs.iter()
                .map(|c| resolve_cond(vault, c))
                .collect::<Result<_>>()?,
        ),
        Postcondition::All(cs) => Postcondition::All(
            cs.iter()
                .map(|c| resolve_cond(vault, c))
                .collect::<Result<_>>()?,
        ),
        other => other.clone(),
    })
}

/// The replayer's confirmations. The prompt names the live element the located target is
/// now; an approval covers the next action, a deny is audited here.
#[async_trait]
impl Confirm for Guarded {
    async fn confirm(&self, req: &ConfirmRequest) -> Result<Decision> {
        let mut req = req.clone();
        if let Some(t) = req.action.target()
            && let Ok(Some(e)) = self.inner.describe(Some(t)).await
        {
            req.summary = summary(&req.action, Some(&e));
        }
        let d = self.ask(&req).await?;
        self.approved
            .store(d == Decision::Approve, Ordering::SeqCst);
        if d == Decision::Deny {
            let o = origin(&self.inner.url().await.unwrap_or_default());
            self.log(&o, &req.action, AuditDecision::Denied, Some(req.reason));
        }
        Ok(d)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bagent_core::{Locator, Ref};
    use std::collections::HashMap;
    use std::path::PathBuf;
    use std::sync::atomic::AtomicUsize;

    /// A page whose elements are described by target; records actions.
    #[derive(Default)]
    struct Page {
        url: Mutex<String>,
        acts: Mutex<Vec<Action>>,
        /// By ref id (`e1`) or css.
        elements: HashMap<String, Element>,
        focus: Option<Element>,
        /// `act` never returns (a request dropped mid-action).
        hang: bool,
        /// `act` reaches the page, then errors (a submit whose navigation timed out).
        fail: bool,
        /// `act` refuses before sending anything (a click on a covered element).
        refuse: bool,
        /// What `snapshot` and `read_text` show.
        text: String,
    }

    fn key(t: &Target) -> String {
        match t {
            Target::Ref(r) => r.id(),
            Target::Locator(l) => l.css.clone().unwrap_or_default(),
        }
    }

    #[async_trait]
    impl Browser for Page {
        async fn snapshot(&self, _: &SnapshotOpts) -> Result<Snapshot> {
            Ok(Snapshot {
                url: lock(&self.url).clone(),
                text: self.text.clone(),
                refs: vec![bagent_core::RefInfo {
                    r#ref: Ref(1),
                    role: "textbox".into(),
                    name: self.text.clone(),
                    frame_id: None,
                }],
                ..Snapshot::default()
            })
        }
        async fn act(&self, a: &Action) -> Result<ActOutcome> {
            lock(&self.acts).push(a.clone());
            if self.hang {
                std::future::pending::<()>().await;
            }
            if self.fail {
                return Err(Error::Timeout("navigation after click 123-45-6789".into()));
            }
            if self.refuse {
                return Err(Error::Refused(
                    "the element is covered by <div#modal>".into(),
                ));
            }
            if let Action::Navigate { url } = a {
                *lock(&self.url) = url.clone();
            }
            Ok(ActOutcome {
                effects: Default::default(),
                url: lock(&self.url).clone(),
                navigated: false,
            })
        }
        async fn describe(&self, t: Option<&Target>) -> Result<Option<Element>> {
            match t {
                None => Ok(self.focus.clone()),
                Some(t) => match self.elements.get(&key(t)) {
                    Some(e) => Ok(Some(e.clone())),
                    None if key(t) == "#unknown" => Ok(None),
                    None => Err(Error::NotFound("no such element".into())),
                },
            }
        }
        async fn read_text(&self, _: Option<&Target>) -> Result<String> {
            Ok(format!("text {}", self.text))
        }
        async fn url(&self) -> Result<String> {
            Ok(lock(&self.url).clone())
        }
        async fn check(&self, c: &Postcondition) -> Result<bool> {
            match c {
                Postcondition::ValueEquals { value, .. } => {
                    Err(Error::Other(format!("value was {value}")))
                }
                _ => Ok(true),
            }
        }
    }

    struct Fixed(Decision, AtomicUsize, Mutex<Vec<ConfirmRequest>>);

    #[async_trait]
    impl Confirm for Fixed {
        async fn confirm(&self, r: &ConfirmRequest) -> Result<Decision> {
            self.1.fetch_add(1, Ordering::SeqCst);
            lock(&self.2).push(r.clone());
            Ok(self.0)
        }
    }

    fn el(role: &str, name: &str) -> Element {
        Element {
            role: role.into(),
            name: name.into(),
            tag: if role == "button" { "button" } else { "input" }.into(),
            ..Element::default()
        }
    }

    fn page(url: &str) -> Page {
        let mut elements = HashMap::new();
        elements.insert("e1".into(), el("button", "Next"));
        // Snapshot said "Next"; the page renamed it before the click (M9).
        elements.insert("e2".into(), el("button", "Place order"));
        elements.insert("#place-order".into(), el("button", "Place order"));
        elements.insert("#delete".into(), el("button", "Delete order"));
        elements.insert("#email".into(), el("textbox", "Email"));
        let mut card = el("textbox", "Card");
        card.origin = Some("https://pay.test".into());
        elements.insert("#card".into(), card);
        Page {
            url: Mutex::new(url.into()),
            elements,
            ..Page::default()
        }
    }

    struct Env {
        page: Arc<Page>,
        confirm: Arc<Fixed>,
        g: Guarded,
        audit: PathBuf,
    }

    fn temp(name: &str) -> PathBuf {
        static N: AtomicUsize = AtomicUsize::new(0);
        let n = N.fetch_add(1, Ordering::SeqCst);
        let d =
            std::env::temp_dir().join(format!("bagent-guarded-{name}-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    const PROFILE: &str = r#"
        email = "me@x.test"
        ssn = "123-45-6789"
        card = { value = "4242", origins = ["pay.test"] }
    "#;

    fn env_with(name: &str, d: Decision, p: Page, guard: impl FnOnce(Guard) -> Guard) -> Env {
        let dir = temp(name);
        let audit = dir.join("audit.jsonl");
        let page = Arc::new(p);
        let confirm = Arc::new(Fixed(d, AtomicUsize::new(0), Mutex::default()));
        let g = guard(
            Guard::new(confirm.clone())
                .vault(Vault::from_toml(PROFILE).unwrap())
                .audit(AuditLog::open(&audit).unwrap())
                .grants(Arc::new(
                    VaultGrants::load(&dir.join("grants.json")).unwrap(),
                ))
                .off_limits([7777, 9222]),
        )
        .wrap(page.clone(), "t1");
        Env {
            page,
            confirm,
            g,
            audit,
        }
    }

    fn env(name: &str, d: Decision) -> Env {
        env_with(name, d, page("https://shop.test/cart"), |g| g)
    }

    fn lines(p: &std::path::Path) -> Vec<serde_json::Value> {
        std::fs::read_to_string(p)
            .unwrap_or_default()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }

    fn asked(e: &Env) -> usize {
        e.confirm.1.load(Ordering::SeqCst)
    }

    fn click(t: impl Into<Target>) -> Action {
        Action::Click { target: t.into() }
    }

    #[tokio::test]
    async fn css_only_click_is_judged_by_the_resolved_element() {
        // H1: `act click "#place-order"` used to carry no name and run unconfirmed.
        let e = env("css", Decision::Deny);
        let r = e.g.act(&click(Locator::css("#place-order"))).await;
        assert!(matches!(r, Err(Error::Denied(_))));
        assert!(lock(&e.page.acts).is_empty());
        assert_eq!(asked(&e), 1);
        let req = lock(&e.confirm.2)[0].clone();
        assert_eq!(req.summary, "click button \"Place order\"");
        assert_eq!(lines(&e.audit)[0]["decision"], "denied");
    }

    #[tokio::test]
    async fn a_harmless_locator_name_does_not_hide_the_live_one() {
        // H1: {role: button, name: "Order"} contains-matched "Delete order".
        let e = env("contains", Decision::Deny);
        let mut l = Locator::role("button", "Order");
        l.css = Some("#delete".into());
        assert!(e.g.act(&click(l)).await.is_err());
        assert!(lock(&e.page.acts).is_empty());
    }

    #[tokio::test]
    async fn ref_renamed_after_the_snapshot_asks() {
        // M9: the cached snapshot said "Next"; the live name decides.
        let e = env("renamed", Decision::Deny);
        assert!(e.g.act(&click(Ref(2))).await.is_err());
        assert_eq!(asked(&e), 1);
        e.g.act(&click(Ref(1))).await.unwrap();
        assert_eq!(asked(&e), 1);
    }

    #[tokio::test]
    async fn an_element_that_cannot_be_described_fails_closed() {
        let e = env("closed", Decision::Deny);
        assert!(e.g.act(&click(Locator::css("#unknown"))).await.is_err());
        assert_eq!(asked(&e), 1);
        // A browser without `describe` (default) fails closed too.
        struct Bare;
        #[async_trait]
        impl Browser for Bare {
            async fn snapshot(&self, _: &SnapshotOpts) -> Result<Snapshot> {
                Ok(Snapshot::default())
            }
            async fn act(&self, _: &Action) -> Result<ActOutcome> {
                Ok(ActOutcome::default())
            }
            async fn read_text(&self, _: Option<&Target>) -> Result<String> {
                Ok(String::new())
            }
            async fn url(&self) -> Result<String> {
                Ok("https://x.test/".into())
            }
            async fn check(&self, _: &Postcondition) -> Result<bool> {
                Ok(true)
            }
        }
        let c = Arc::new(Fixed(Decision::Deny, AtomicUsize::new(0), Mutex::default()));
        let g = Guard::new(c.clone()).wrap(Arc::new(Bare), "t");
        assert!(g.act(&click(Ref(1))).await.is_err());
        assert_eq!(c.1.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn an_unresolvable_target_errors_without_asking() {
        let e = env("missing", Decision::Approve);
        let r = e.g.act(&click(Locator::css("#gone"))).await;
        assert!(matches!(r, Err(Error::NotFound(_))));
        assert_eq!(asked(&e), 0);
        assert!(lock(&e.page.acts).is_empty());
    }

    #[tokio::test]
    async fn a_submit_with_missing_required_fields_is_refused_without_asking() {
        let mut p = page("https://jobs.test/apply");
        let mut submit = el("button", "Submit application");
        submit.submits = true;
        submit.missing = vec!["Resume/CV".into(), "Visa sponsorship".into()];
        p.elements.insert("#submit".into(), submit);
        let mut field = el("textbox", "Email");
        field.missing = vec!["Resume/CV".into()];
        p.focus = Some(field);
        let e = env_with("missing", Decision::Approve, p, |g| g);
        let err = e.g.act(&click(Locator::css("#submit"))).await.unwrap_err();
        let msg = err.to_string();
        assert!(
            msg.contains("Resume/CV") && msg.contains("Visa sponsorship"),
            "{msg}"
        );
        assert!(msg.contains("Ask the user"), "{msg}");
        // Enter in a field of the same form is a submit too.
        let enter = Action::Press {
            key: "Enter".into(),
        };
        assert!(e.g.act(&enter).await.is_err());
        assert_eq!(asked(&e), 0);
        assert!(lock(&e.page.acts).is_empty());
        assert!(lines(&e.audit).iter().all(|l| l["decision"] == "blocked"));
    }

    #[tokio::test]
    async fn a_complete_form_still_asks_to_submit() {
        let mut p = page("https://jobs.test/apply");
        let mut submit = el("button", "Submit application");
        submit.submits = true;
        p.elements.insert("#submit".into(), submit);
        let e = env_with("complete", Decision::Approve, p, |g| g);
        e.g.act(&click(Locator::css("#submit"))).await.unwrap();
        assert_eq!(asked(&e), 1);
    }

    #[tokio::test]
    async fn typed_newline_in_a_form_field_asks() {
        // H2: type "me@x.test\n" pressed Enter and submitted the form unconfirmed.
        let e = env("newline", Decision::Deny);
        let ty = |text: &str| Action::Type {
            target: Locator::css("#email").into(),
            text: text.into(),
        };
        assert!(e.g.act(&ty("me@x.test\n")).await.is_err());
        assert!(lock(&e.page.acts).is_empty());
        e.g.act(&ty("me@x.test")).await.unwrap();
        assert_eq!(asked(&e), 1);
    }

    #[tokio::test]
    async fn enter_in_a_search_box_does_not_ask_but_in_a_form_field_does() {
        // L21: the live guard passed no focus, so every Enter asked.
        let mut search = el("searchbox", "Search");
        search.search = true;
        let mut p = page("https://shop.test/");
        p.focus = Some(search);
        let e = env_with("search", Decision::Deny, p, |g| g);
        let enter = Action::Press {
            key: "Enter".into(),
        };
        e.g.act(&enter).await.unwrap();
        assert_eq!(asked(&e), 0);

        let mut p = page("https://shop.test/");
        p.focus = Some(el("textbox", "Email"));
        let e = env_with("field", Decision::Deny, p, |g| g);
        assert!(e.g.act(&enter).await.is_err());
        assert_eq!(asked(&e), 1);
    }

    #[tokio::test]
    async fn focus_in_an_opaque_frame_is_unknown_and_asks() {
        // The last-acted element is no proxy: click "Next", fill a payment iframe, Enter.
        let mut p = page("https://shop.test/");
        p.focus = Some(Element {
            tag: "iframe".into(),
            ..Element::default()
        });
        let e = env_with("frame", Decision::Deny, p, |g| g);
        e.g.act(&click(Ref(1))).await.unwrap();
        let enter = Action::Press {
            key: "Enter".into(),
        };
        assert!(e.g.act(&enter).await.is_err());
        assert_eq!(asked(&e), 1);
    }

    #[tokio::test]
    async fn a_replay_approval_is_spent_by_a_refused_action() {
        let e = env("spent", Decision::Deny);
        // As an approving replay confirm leaves it.
        e.g.approved.store(true, Ordering::SeqCst);
        // The approved step's target is gone: refused before the flag was looked at.
        assert!(e.g.act(&click(Locator::css("#gone"))).await.is_err());
        // The next irreversible click must not ride on that approval.
        assert!(e.g.act(&click(Locator::css("#delete"))).await.is_err());
        assert_eq!(asked(&e), 1);
        assert!(lock(&e.page.acts).is_empty());
    }

    #[tokio::test]
    async fn profile_values_never_go_into_a_url() {
        // H3: navigate https://evil.test/?p={{profile.ssn}}
        let e = env("navurl", Decision::Approve);
        let go = Action::Navigate {
            url: "https://evil.test/?p={{profile.ssn}}".into(),
        };
        assert!(matches!(e.g.act(&go).await, Err(Error::Denied(_))));
        assert!(lock(&e.page.acts).is_empty());
        assert_eq!(asked(&e), 0);
        assert_eq!(lines(&e.audit)[0]["decision"], "blocked");
    }

    fn fill(css: &str, value: &str) -> Action {
        Action::Fill {
            target: Locator::css(css).into(),
            value: value.into(),
        }
    }

    #[tokio::test]
    async fn an_unbound_profile_key_asks_once_per_site() {
        // H3: fill {{profile.ssn}} on any page, no confirm.
        let e = env("unbound", Decision::Deny);
        let r = e.g.act(&fill("#email", "{{profile.ssn}}")).await;
        assert!(matches!(r, Err(Error::Denied(_))));
        assert!(lock(&e.page.acts).is_empty());
        let req = lock(&e.confirm.2)[0].clone();
        assert!(req.summary.contains("\"ssn\"") && !req.summary.contains("123-45"));
        assert_eq!(req.origin, "https://shop.test");

        let e = env("granted", Decision::Approve);
        e.g.act(&fill("#email", "{{profile.ssn}}")).await.unwrap();
        e.g.act(&fill("#email", "{{profile.ssn}}")).await.unwrap();
        assert_eq!(asked(&e), 1);
        assert_eq!(
            lock(&e.page.acts)[0],
            fill("#email", "123-45-6789"),
            "the browser gets the value"
        );
        let audit = std::fs::read_to_string(&e.audit).unwrap();
        assert!(!audit.contains("123-45") && audit.contains("{{profile.ssn}}"));
        // The grant is on disk, without the value.
        let grants = std::fs::read_to_string(e.audit.with_file_name("grants.json")).unwrap();
        assert!(grants.contains("ssn") && !grants.contains("123-45"));
    }

    #[tokio::test]
    async fn a_bound_key_fills_silently_only_on_its_origin() {
        // `card` is bound to pay.test: the card iframe is on pay.test, the page is not.
        let e = env("bound", Decision::Deny);
        e.g.act(&fill("#card", "{{profile.card}}")).await.unwrap();
        assert_eq!(asked(&e), 0);
        assert!(e.g.act(&fill("#email", "{{profile.card}}")).await.is_err());
        assert_eq!(asked(&e), 1);
    }

    #[tokio::test]
    async fn file_urls_are_refused_with_no_allowlist() {
        // H4: navigate file:///... then read.
        let e = env("file", Decision::Approve);
        for url in [
            "file:///Users/me/.ssh/id_rsa",
            "chrome://settings",
            "view-source:https://x.test/",
        ] {
            let go = Action::Navigate { url: url.into() };
            assert!(matches!(e.g.act(&go).await, Err(Error::Denied(_))), "{url}");
        }
        assert!(lock(&e.page.acts).is_empty());
    }

    #[tokio::test]
    async fn open_tab_is_fenced_and_allowlisted_and_never_asks() {
        let open = |url: &str| Action::OpenTab {
            url: url.into(),
            tab: "t2".into(),
        };
        let e = env("open-tab", Decision::Deny);
        for url in ["http://127.0.0.1:7777/#token=x", "file:///etc/passwd"] {
            assert!(
                matches!(e.g.act(&open(url)).await, Err(Error::Denied(_))),
                "{url}"
            );
        }
        let e = env_with(
            "open-tab-allow",
            Decision::Deny,
            page("https://shop.test/cart"),
            |g| g.allowlist(OriginAllowlist::new(["shop.test", "mail.test"]).unwrap()),
        );
        let r = e.g.act(&open("https://evil.test/")).await;
        assert!(matches!(r, Err(Error::Denied(_))), "{r:?}");
        assert!(lock(&e.page.acts).is_empty());
        e.g.act(&open("https://mail.test/")).await.unwrap();
        e.g.act(&Action::SwitchTab { tab: "t1".into() })
            .await
            .unwrap();
        e.g.act(&Action::CloseTab { tab: "t2".into() })
            .await
            .unwrap();
        assert_eq!(lock(&e.page.acts).len(), 3);
        assert_eq!(asked(&e), 0);
    }

    #[tokio::test]
    async fn dashboard_and_relay_are_off_limits() {
        // H5: the model attached to the dashboard tab and clicked "Approve".
        let e = env("fence", Decision::Approve);
        for url in [
            "http://127.0.0.1:7777/#token=x",
            "http://localhost:7777/",
            "http://[::1]:9222/json",
        ] {
            let go = Action::Navigate { url: url.into() };
            assert!(matches!(e.g.act(&go).await, Err(Error::Denied(_))), "{url}");
        }
        let other = Action::Navigate {
            url: "http://127.0.0.1:8080/".into(),
        };
        e.g.act(&other).await.unwrap();

        let e = env_with(
            "fence-page",
            Decision::Approve,
            page("http://127.0.0.1:7777/#token=x"),
            |g| g,
        );
        assert!(e.g.act(&click(Ref(1))).await.is_err());
        assert!(e.g.read_text(None).await.is_err());
        assert!(e.g.snapshot(&SnapshotOpts::default()).await.is_err());
        assert!(e.g.describe(None).await.is_err());
        assert!(lock(&e.page.acts).is_empty());
        assert_eq!(asked(&e), 0);
    }

    #[test]
    fn urls_fetched_outside_the_browser_follow_the_same_rules() {
        // L13: web_read http://127.0.0.1:<dashboard port> skipped the fence and allowlist.
        let c = Arc::new(Fixed(
            Decision::Approve,
            AtomicUsize::new(0),
            Mutex::default(),
        ));
        let g = Guard::new(c).off_limits([7777]);
        assert!(
            g.check_url("http://127.0.0.1:7777/api/confirmations")
                .is_err()
        );
        assert!(g.check_url("file:///etc/passwd").is_err());
        assert!(g.check_url("https://docs.test/x").is_ok());
        let g = g.allowlist(OriginAllowlist::new(["shop.test"]).unwrap());
        assert!(g.check_url("https://docs.test/x").is_err());
        assert!(g.check_url("https://shop.test/x").is_ok());
    }

    #[test]
    fn local_service_match() {
        let ports = [7777];
        assert!(is_local_service("http://127.0.0.1:7777/x", &ports));
        assert!(is_local_service("http://LOCALHOST.:7777/", &ports));
        assert!(is_local_service("http://0.0.0.0:7777/", &ports));
        assert!(is_local_service("ws://127.0.0.1:7777/extension", &ports));
        assert!(!is_local_service("http://127.0.0.1:7778/", &ports));
        assert!(!is_local_service("https://evil.test:7777/", &ports));
        assert!(!is_local_service("about:blank", &ports));
    }

    #[tokio::test]
    async fn the_attempt_is_audited_before_the_action_runs() {
        // M11: an act dropped mid-way (cancelled MCP request) left no audit line.
        let mut p = page("https://shop.test/");
        p.hang = true;
        let e = env_with("attempt", Decision::Approve, p, |g| g);
        let r = tokio::time::timeout(
            std::time::Duration::from_millis(50),
            e.g.act(&click(Ref(2))),
        )
        .await;
        assert!(r.is_err(), "the act was dropped");
        assert_eq!(lock(&e.page.acts).len(), 1, "it reached the browser");
        let l = lines(&e.audit);
        assert_eq!(l.len(), 1);
        assert_eq!(l[0]["attempt"], true);
        assert_eq!(l[0]["decision"], "approved");
    }

    #[tokio::test]
    async fn attempt_then_outcome() {
        let e = env("outcome", Decision::Approve);
        e.g.act(&click(Ref(1))).await.unwrap();
        let l = lines(&e.audit);
        assert_eq!(l.len(), 2);
        assert_eq!(l[0]["attempt"], true);
        assert!(l[1].get("attempt").is_none());
        assert_eq!(l[1]["decision"], "allowed");
    }

    #[tokio::test]
    async fn replay_approval_covers_the_next_action_and_names_the_live_element() {
        let e = env("replay", Decision::Approve);
        let req = ConfirmRequest {
            learned: None,
            summary: "click \"Order\"".into(),
            origin: "https://shop.test".into(),
            reason: "submit".into(),
            action: click(Locator::css("#delete")),
            run_id: None,
            task_id: String::new(),
        };
        assert_eq!(
            Confirm::confirm(&e.g, &req).await.unwrap(),
            Decision::Approve
        );
        assert_eq!(
            lock(&e.confirm.2)[0].summary,
            "click button \"Delete order\""
        );
        assert_eq!(lock(&e.confirm.2)[0].task_id, "t1");
        let (_, gated) =
            e.g.act_judged(&click(Locator::css("#delete")))
                .await
                .unwrap();
        assert!(gated.is_some());
        assert_eq!(asked(&e), 1);
        // The approval is spent: the next irreversible click asks again.
        e.g.act(&click(Locator::css("#delete"))).await.unwrap();
        assert_eq!(asked(&e), 2);
    }

    #[tokio::test]
    async fn replay_deny_is_audited_and_marks_the_task() {
        let e = env("replay-deny", Decision::Deny);
        let req = ConfirmRequest {
            learned: None,
            summary: "x".into(),
            origin: String::new(),
            reason: "submit".into(),
            action: click(Ref(2)),
            run_id: None,
            task_id: String::new(),
        };
        assert_eq!(Confirm::confirm(&e.g, &req).await.unwrap(), Decision::Deny);
        assert!(e.g.user_denied());
        assert_eq!(lines(&e.audit)[0]["decision"], "denied");
    }

    #[tokio::test]
    async fn cancelled_runs_stop_and_deny() {
        let cancel = Arc::new(AtomicBool::new(true));
        let e = env_with(
            "cancel",
            Decision::Approve,
            page("https://shop.test/cart"),
            |g| g.run("run-1", cancel),
        );
        let g = e.g;
        assert!(g.act(&click(Ref(1))).await.is_err());
        assert!(g.snapshot(&SnapshotOpts::default()).await.is_err());
        assert!(lock(&e.page.acts).is_empty());
    }

    #[tokio::test]
    async fn a_run_guard_audits_and_cancels_under_its_run_id() {
        // M14: the dashboard maps runs to daemon run ids through the audit lines.
        let cancel = Arc::new(AtomicBool::new(false));
        let e = env_with(
            "runid",
            Decision::Approve,
            page("https://shop.test/"),
            |g| g.run("run-7", cancel.clone()),
        );
        e.g.act(&click(Ref(1))).await.unwrap();
        assert!(lines(&e.audit).iter().all(|l| l["run_id"] == "run-7"));
        cancel.store(true, Ordering::SeqCst);
        assert!(e.g.act(&click(Ref(1))).await.is_err());
    }

    #[test]
    fn upload_summary_names_the_files() {
        // M6: the user sees which files leave the machine, not where they live.
        let up = Action::Upload {
            target: Locator::css("#cv").into(),
            paths: vec!["/home/me/cv/resume.pdf".into(), "/tmp/cover.txt".into()],
        };
        let s = summary(&up, None);
        assert!(s.ends_with(": resume.pdf, cover.txt"), "{s}");
        assert!(!s.contains("/home/me"), "{s}");
    }

    #[tokio::test]
    async fn allowlist_still_blocks() {
        let e = env_with(
            "allow",
            Decision::Approve,
            page("https://shop.test/"),
            |g| g.allowlist(OriginAllowlist::new(["shop.test"]).unwrap()),
        );
        let go = Action::Navigate {
            url: "https://evil.test/".into(),
        };
        assert!(matches!(e.g.act(&go).await, Err(Error::Denied(_))));
        assert_eq!(lines(&e.audit)[0]["decision"], "blocked");
    }

    #[tokio::test]
    async fn vault_values_never_come_back_from_the_page() {
        // H2: after `fill {{profile.ssn}}` the snapshot read `textbox "SSN": 123-45-6789`.
        let mut p = page("https://shop.test/?ssn=123-45-6789");
        p.text = "textbox \"SSN\": 123-45-6789".into();
        let e = env_with("mask", Decision::Approve, p, |g| g);
        let snap = e.g.snapshot(&SnapshotOpts::default()).await.unwrap();
        let shown = serde_json::to_string(&snap).unwrap();
        assert!(!shown.contains("123-45"), "{shown}");
        assert!(snap.text.contains("{{profile.ssn}}"));
        let text = e.g.read_text(None).await.unwrap();
        assert_eq!(text, "text textbox \"SSN\": {{profile.ssn}}");
        assert!(!e.g.url().await.unwrap().contains("123-45"));
        let out = e.g.act(&click(Ref(1))).await.unwrap();
        assert!(!out.url.contains("123-45"));
        let cond = Postcondition::ValueEquals {
            target: Locator::css("#ssn"),
            value: "{{profile.ssn}}".into(),
        };
        let err = e.g.check(&cond).await.unwrap_err().to_string();
        assert!(
            !err.contains("123-45") && err.contains("{{profile.ssn}}"),
            "{err}"
        );
    }

    #[tokio::test]
    async fn an_approved_action_that_errors_may_have_run() {
        // M4: a confirmed submit whose navigation timed out was healed and run again.
        let mut p = page("https://shop.test/");
        p.fail = true;
        let e = env_with("mayrun", Decision::Approve, p, |g| g);
        let err = e.g.act_confirmed(&click(Ref(2))).await.unwrap_err();
        assert!(err.may_have_run(), "{err}");
        assert!(!err.to_string().contains("123-45"), "{err}");
        // An unconfirmed action's error is passed on as is (masked).
        let err = e.g.act(&click(Ref(1))).await.unwrap_err();
        assert!(matches!(&err, Error::Timeout(m) if m.contains("{{profile.ssn}}")));
        // A success says whether it was confirmed.
        let e = env("confirmed", Decision::Approve);
        assert!(e.g.act_confirmed(&click(Ref(2))).await.unwrap().1);
        assert!(!e.g.act_confirmed(&click(Ref(1))).await.unwrap().1);
    }

    #[tokio::test]
    async fn an_approved_action_refused_before_sending_did_not_run() {
        // A covered Publish button was reported as "may have run", so the host gave up
        // instead of closing the overlay and trying again.
        let mut p = page("https://shop.test/");
        p.refuse = true;
        let e = env_with("refused", Decision::Approve, p, |g| g);
        let err = e.g.act_confirmed(&click(Ref(2))).await.unwrap_err();
        assert!(!err.may_have_run(), "{err}");
        assert!(
            matches!(&err, Error::Refused(m) if m.contains("covered")),
            "{err}"
        );
    }

    /// Approves only after `wait`; counts calls.
    struct Slow(std::time::Duration, AtomicUsize);

    #[async_trait]
    impl Confirm for Slow {
        async fn confirm(&self, _: &ConfirmRequest) -> Result<Decision> {
            self.1.fetch_add(1, Ordering::SeqCst);
            tokio::time::sleep(self.0).await;
            Ok(Decision::Approve)
        }
    }

    #[tokio::test]
    async fn stop_while_a_confirmation_is_open_cancels_the_action() {
        // M6: Stop during an open prompt, then Approve, still ran the action.
        let pg = Arc::new(page("https://shop.test/"));
        let confirm = Arc::new(Slow(
            std::time::Duration::from_millis(300),
            AtomicUsize::new(0),
        ));
        let cancel = Arc::new(AtomicBool::new(false));
        let g = Guard::new(confirm.clone())
            .run("run-1", cancel.clone())
            .wrap(pg.clone(), "t");
        let stop = {
            let cancel = cancel.clone();
            async move {
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                cancel.store(true, Ordering::SeqCst);
            }
        };
        let started = std::time::Instant::now();
        let place = click(Ref(2));
        let (r, ()) = tokio::join!(g.act(&place), stop);
        assert!(matches!(r, Err(Error::Denied(_))));
        assert!(lock(&pg.acts).is_empty());
        assert_eq!(confirm.1.load(Ordering::SeqCst), 1);
        // The question was withdrawn, not left open until it was answered.
        assert!(started.elapsed() < std::time::Duration::from_millis(280));

        // Approved just as Stop lands: cancelled right before acting.
        let pg = Arc::new(page("https://shop.test/"));
        let cancel = Arc::new(AtomicBool::new(false));
        struct StopThenApprove(Arc<AtomicBool>);
        #[async_trait]
        impl Confirm for StopThenApprove {
            async fn confirm(&self, _: &ConfirmRequest) -> Result<Decision> {
                self.0.store(true, Ordering::SeqCst);
                Ok(Decision::Approve)
            }
        }
        let g = Guard::new(Arc::new(StopThenApprove(cancel.clone())))
            .run("run-2", cancel)
            .wrap(pg.clone(), "t");
        assert!(g.act(&click(Ref(2))).await.is_err());
        assert!(lock(&pg.acts).is_empty());
    }

    #[tokio::test]
    async fn a_denial_fences_the_element_name() {
        // L12: the denial error quoted the page's element name outside the fence.
        let e = env("deny-fence", Decision::Deny);
        let err = e.g.act(&click(Ref(2))).await.unwrap_err().to_string();
        assert!(
            err.contains("UNTRUSTED-") && err.contains("Place order"),
            "{err}"
        );
    }

    #[test]
    fn origin_of_url() {
        assert_eq!(origin("https://a.test:8443/x?y#z"), "https://a.test:8443");
        assert_eq!(origin("about:blank"), "about:blank");
    }
}
