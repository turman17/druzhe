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
//!    `Confirm for Guarded`. Before the classifier, learned approvals decide clicks and
//!    checks ([`EffectsMemory`]): the user's standing choice, else what the element was seen
//!    to do. After it runs, what it did is remembered.
//! 6. A cancel check (the user may have pressed Stop while a confirmation was open), an
//!    `attempt` audit line, then the action, then its outcome line: a dropped future can
//!    never leave an action that ran unaudited.
//! 7. A confirmed action that errors may still have run (the click went out, the navigation
//!    timed out), so it fails with `Error::may_have_run` and callers never retry it.
//!
//! What comes back (snapshots, text, URLs, element descriptions, errors) has every vault
//! value replaced by its `{{profile.key}}`, so a model never holds a literal secret it could
//! type on another origin.

use std::cell::Cell;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use bagent_core::relay::Remember;
use bagent_core::{
    ActOutcome, Action, Browser, Code, Confirm, ConfirmRequest, Decision, Element, Error, Field,
    Hold, MAY_HAVE_RUN, Postcondition, Result, Revealed, Sending, Snapshot, SnapshotOpts, Target,
    upload_file,
};
use url::Url;

use crate::classify::{element_label, live_reason};
use crate::effects::{EffectsMemory, Rule, Sig};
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
    effects: Arc<EffectsMemory>,
    audit: Option<Arc<AuditLog>>,
    /// Loopback ports of our own services (dashboard, relay).
    off_limits: Vec<u16>,
    stop_on_captcha: bool,
    /// Asked before a captcha stops the task: the user may solve it meanwhile.
    handover: Option<Arc<dyn Handover>>,
    /// Daemon run id and cancel flag every wrapped `Guarded` starts with.
    run: Option<(String, Arc<AtomicBool>)>,
    /// A cancel flag with no run (a host's act), when `run` is unset.
    cancel: Option<Arc<AtomicBool>>,
    /// Folders `upload` may read from, checked before anyone is asked; unset leaves the
    /// check to the page.
    upload_dirs: Option<Vec<PathBuf>>,
    /// Approval mode, trusted sites and refusals, unless `live` gives them per action.
    policy: Policy,
    /// Read at every action, so a change applies to the next step of a running task.
    live: Option<Arc<dyn Fn() -> Policy + Send + Sync>>,
}

/// The user's approval choices for a guard, read at each action.
#[derive(Clone, Default)]
pub struct Policy {
    /// "Don't ask me": nothing that sends data is asked about (still audited).
    pub approvals_off: bool,
    pub trusted: TrustedSites,
    /// Set: every action that changes a page is refused with this message.
    pub read_only: Option<String>,
    /// Set: every action is refused with this message.
    pub refuse_all: Option<String>,
}

/// Sites where held data goes out without asking, when both the element's frame and every
/// request's destination are on one. A pattern without a scheme trusts https only; plain http
/// needs an explicit `http://` pattern.
#[derive(Clone, Default)]
pub struct TrustedSites {
    any: OriginAllowlist,
    http: OriginAllowlist,
}

impl TrustedSites {
    pub fn new<S: AsRef<str>>(patterns: &[S]) -> Result<Self> {
        let http: Vec<&str> = patterns
            .iter()
            .map(AsRef::as_ref)
            .filter(|p| p.trim().starts_with("http://"))
            .collect();
        Ok(Self {
            any: OriginAllowlist::new(patterns)?,
            http: OriginAllowlist::new(http)?,
        })
    }

    /// True when `origin` (`scheme://host[:port]`) is trusted.
    pub fn trusts(&self, origin: &str) -> bool {
        let list = match origin.split_once("://") {
            Some(("https", _)) => &self.any,
            Some(("http", _)) => &self.http,
            _ => return false,
        };
        list.is_restricted() && list.allows(&format!("{origin}/"))
    }
}

impl Guard {
    pub fn new(confirm: Arc<dyn Confirm>) -> Self {
        Self {
            confirm,
            allow: OriginAllowlist::default(),
            vault: Arc::new(Vault::empty()),
            grants: Arc::new(VaultGrants::in_memory()),
            effects: Arc::new(EffectsMemory::in_memory()),
            audit: None,
            off_limits: Vec::new(),
            stop_on_captcha: false,
            handover: None,
            run: None,
            cancel: None,
            upload_dirs: None,
            policy: Policy::default(),
            live: None,
        }
    }

    /// Ties every `Guarded` this wraps to daemon run `run_id`, which `cancel` can stop
    /// between steps.
    pub fn run(mut self, run_id: impl Into<String>, cancel: Arc<AtomicBool>) -> Self {
        self.run = Some((run_id.into(), cancel));
        self
    }

    /// Ties every `Guarded` this wraps to `cancel` without a run id (a host's act), so Stop
    /// withdraws a confirmation it has open.
    pub fn cancel_on(mut self, cancel: Arc<AtomicBool>) -> Self {
        self.cancel = Some(cancel);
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

    /// Where what buttons do, and the user's choices for them, are remembered.
    pub fn effects(mut self, memory: Arc<EffectsMemory>) -> Self {
        self.effects = memory;
        self
    }

    pub fn audit(mut self, log: impl Into<Arc<AuditLog>>) -> Self {
        self.audit = Some(log.into());
        self
    }

    /// Uploads of files outside `dirs` fail before the user is asked to approve them: an
    /// approval the page would then refuse is wasted.
    pub fn upload_dirs(mut self, dirs: Vec<PathBuf>) -> Self {
        self.upload_dirs = Some(dirs);
        self
    }

    /// On these sites, a held request goes out without asking when its destination is
    /// trusted too; a profile key on a site it is not bound to is still asked about.
    pub fn trusted_sites(mut self, sites: TrustedSites) -> Self {
        self.policy.trusted = sites;
        self
    }

    /// The user's "Don't ask me": nothing that sends data is asked about (still audited).
    pub fn approvals_off(mut self, off: bool) -> Self {
        self.policy.approvals_off = off;
        self
    }

    /// Refuses every action except navigating, waiting, scrolling and tab switches, with
    /// `why` as the error.
    pub fn read_only(mut self, why: impl Into<String>) -> Self {
        self.policy.read_only = Some(why.into());
        self
    }

    /// Reads the policy from `f` at every action instead of the fixed one above.
    pub fn live_policy(mut self, f: Arc<dyn Fn() -> Policy + Send + Sync>) -> Self {
        self.live = Some(f);
        self
    }

    fn policy(&self) -> Policy {
        match &self.live {
            Some(f) => f(),
            None => self.policy.clone(),
        }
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

    /// With `stop_on_captcha`, a captcha is handed to the user through `h` first; the task
    /// stops only when they do not solve it.
    pub fn handover(mut self, h: Arc<dyn Handover>) -> Self {
        self.handover = Some(h);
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
            cancel: (self.run.as_ref().map(|r| &r.1))
                .or(self.cancel.as_ref())
                .cloned()
                .unwrap_or_default(),
            approved: AtomicBool::new(false),
            trust_next: AtomicBool::new(false),
            denied: AtomicBool::new(false),
            captcha: Mutex::new(None),
        }
    }
}

/// Hands a human check to the user and waits for them (the daemon notifies them).
#[async_trait]
pub trait Handover: Send + Sync {
    /// Waits until `page` stops showing the check; false when it was not solved in time.
    async fn handover(&self, page: &dyn Browser, kind: CaptchaKind, task_id: &str) -> bool;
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

tokio::task_local! {
    /// The "remember" choice that came with the answer a guard is waiting for.
    static REMEMBER: Cell<Option<Remember>>;
}

/// For a `Confirm` whose answer came with "always allow on this site" or "always ask": the
/// guard waiting on it keeps the choice for the element it asked about. Outside a guard's
/// question (or for one that is not about an element) it does nothing.
pub fn remember_answer(choice: Remember) {
    let _ = REMEMBER.try_with(|c| c.set(Some(choice)));
}

/// Prompt text for an element never seen before.
const FIRST_TIME: &str = "first time: Druzhe will learn what this does";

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
    /// Set when a replayed step was let through on a trusted site: the next action is held
    /// so its destination is checked, consumed by it.
    trust_next: AtomicBool,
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
        Ok(self.ask_remembering(req).await?.0)
    }

    /// [`Self::ask`], and the "remember" choice the answer came with.
    async fn ask_remembering(&self, req: &ConfirmRequest) -> Result<(Decision, Option<Remember>)> {
        if self.cancelled() {
            return Ok((Decision::Deny, None));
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
        let asked = REMEMBER.scope(Cell::new(None), async {
            let d = tokio::select! {
                d = self.guard.confirm.confirm(&req) => d,
                () = cancelled => Ok(Decision::Deny),
            };
            (d, REMEMBER.with(Cell::get))
        });
        let (d, remember) = asked.await;
        let d = match d {
            // Not a "no": audited with its code, so the log tells the two apart.
            Err(e) if e.code() == Some(Code::ApprovalTimeout) => {
                self.log(
                    &req.origin,
                    &req.action,
                    AuditDecision::Unanswered,
                    Some(e.to_string()),
                );
                return Err(e);
            }
            d => d?,
        };
        // Stop pressed as the answer came in: the run is over either way.
        if d == Decision::Deny || self.cancelled() {
            self.denied.store(true, Ordering::SeqCst);
            // "Always allow" sent with a deny is no allow.
            return Ok((Decision::Deny, remember.filter(|r| *r == Remember::Ask)));
        }
        Ok((d, remember))
    }

    /// Keeps the user's standing choice for `sig`; a failed save only means it is asked again.
    fn remember(&self, sig: Option<&Sig>, choice: Option<Remember>) {
        if let (Some(sig), Some(choice)) = (sig, choice)
            && let Err(e) = self.guard.effects.set_user(sig, choice)
        {
            tracing::warn!("learned approvals: {e}");
        }
    }

    /// What memory knows about the element `action` activates, and the rule it gives.
    /// A form's submit button is never relaxed by what was seen: a GET form, or a post the
    /// browser did not report, would teach "only changes the page". The classifier decides.
    fn learned(&self, action: &Action, el: Option<&Element>, origin: &str) -> (Option<Sig>, Rule) {
        let sig = Sig::of(action, el, origin);
        let rule = match sig.as_ref().map(|s| self.guard.effects.rule(s)) {
            Some(Rule::UiOnly) if el.is_some_and(|e| e.submits && !e.search) => Rule::Unknown,
            Some(r) => r,
            None => Rule::Unknown,
        };
        (sig, rule)
    }

    /// The prompt's line on what was learned about `sig`.
    fn learned_text(&self, sig: Option<&Sig>, rule: &Rule) -> Option<String> {
        let sig = sig?;
        Some(match rule {
            Rule::Commits(last) => format!("last time it sent {last}"),
            Rule::UserAsk => match self.guard.effects.last(sig) {
                Some(last) => format!("you chose to always ask; last time it sent {last}"),
                None => "you chose to always ask here".into(),
            },
            Rule::UserAllow | Rule::UiOnly | Rule::Unknown => FIRST_TIME.into(),
        })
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
        let replay_trusted = self.trust_next.swap(false, Ordering::SeqCst);
        let policy = self.guard.policy();
        self.check_cancel()?;
        let url = self.inner.url().await?;
        let page_origin = origin(&url);
        let blocked = |e| self.refuse(&page_origin, action, e);
        self.fence(&url).map_err(blocked)?;
        if let Action::Navigate { url: dest } | Action::OpenTab { url: dest, .. } = action {
            self.fence(dest).map_err(blocked)?;
        }
        if let Some(why) = &policy.refuse_all {
            return Err(blocked(Error::Denied(why.clone())));
        }
        if let Some(why) = &policy.read_only
            && !matches!(
                action,
                Action::Navigate { .. }
                    | Action::Wait { .. }
                    | Action::Scroll { .. }
                    | Action::OpenTab { .. }
                    | Action::SwitchTab { .. }
                    | Action::CloseTab { .. }
            )
        {
            return Err(blocked(Error::Denied(why.clone())));
        }
        let resolved = self.guard.vault.resolve_action(action).map_err(blocked)?;
        self.guard
            .allow
            .check_action(&url, resolved.expose())
            .map_err(blocked)?;
        // The same rule the page applies, before anyone is asked. Passed on as is: a missing
        // file stays `NotFound`, a folder outside the list stays `Refused` (the user can
        // allow it).
        if let (Action::Upload { paths, .. }, Some(dirs)) =
            (resolved.expose(), &self.guard.upload_dirs)
        {
            for p in paths {
                if let Err(e) = upload_file(p, dirs) {
                    self.log(
                        &page_origin,
                        action,
                        AuditDecision::Blocked,
                        Some(e.to_string()),
                    );
                    return Err(e);
                }
            }
        }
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
        // Why a profile key went in unasked (approvals off).
        let mut keys_unasked = None;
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
            // Approvals off: used, audited, and not granted, so it asks again once they
            // are back on.
            if policy.approvals_off {
                decision = AuditDecision::Approved;
                keys_unasked = Some(format!(
                    "used without asking (approvals off): profile key {key:?}: {reason}"
                ));
                continue;
            }
            let req = self.request(
                format!("use profile key {key:?}"),
                &key_origin,
                &reason,
                action,
            );
            let d = self
                .ask(&req)
                .await
                .map_err(|e| unanswered(e, "nothing ran"))?;
            if d == Decision::Deny {
                self.log(&page_origin, action, AuditDecision::Denied, Some(reason));
                return Err(Error::Denied(format!(
                    "{}: user denied profile key {key:?} on {key_origin}",
                    Code::DeniedByUser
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

        let (sig, rule) = self.learned(action, el.as_ref(), &key_origin);
        let classified = || live_reason(action, el.as_ref(), focus.as_ref());
        // Why it runs without asking, when memory decided that.
        let mut note = None;
        let ask = match &rule {
            _ if replay_approved => None,
            Rule::UserAllow => {
                note = Some("you chose: always allow on this site".to_string());
                None
            }
            Rule::UiOnly => {
                note = Some("learned: only changes the page".to_string());
                None
            }
            Rule::UserAsk => {
                Some(classified().unwrap_or_else(|| "you chose to always ask here".into()))
            }
            Rule::Commits(last) => Some(format!("last time this sent {last}")),
            Rule::Unknown => classified(),
        };
        // A replayed step let through on a trusted site is held like a flagged one.
        let ask = match ask {
            None if replay_trusted => Some("a step of a flow, on a trusted site".to_string()),
            ask => ask,
        };
        // Approvals off: what would be asked runs, audited as approved.
        let unasked = ask
            .as_ref()
            .filter(|_| !replay_approved && policy.approvals_off)
            .map(|reason| format!("sent without asking (approvals off): {reason}"));
        let ask = if unasked.is_some() { None } else { ask };
        // The element's own frame (not the top page) must be trusted, and the user's
        // "always ask" wins. Each held request's destination is checked in `Asker`.
        let trusted = policy.trusted.trusts(&key_origin) && !matches!(rule, Rule::UserAsk);
        // An unknown element the classifier flags runs at once; only the data it sends is
        // asked about (ADR 0014), so a GET filter form runs and a POST is held. Enter in a
        // field (pressed or typed) is held the same way: it may only add a chip. A submit
        // into another tab stays asked first: that tab is out of this page's reach. So does
        // a key press with unknown focus.
        let holdable = match action {
            Action::Click { .. } => !el.as_ref().is_some_and(|e| e.submits && e.new_tab),
            Action::Type { .. } => el.as_ref().is_some_and(|e| !e.new_tab),
            Action::Press { .. } => focus.as_ref().is_some_and(|e| !e.new_tab),
            _ => false,
        };
        let hold = match (&ask, &rule) {
            (Some(reason), Rule::Unknown) if holdable && !replay_approved => Some(reason.clone()),
            // On a trusted site, a button seen to send is held too, so where it sends is
            // checked rather than asked about blindly.
            (Some(reason), Rule::Commits(_)) if trusted && holdable && !replay_approved => {
                Some(reason.clone())
            }
            (Some(reason), _) if replay_trusted && holdable => Some(reason.clone()),
            _ => None,
        };
        if let Some(classified) = hold {
            let learned = self.learned_text(sig.as_ref(), &rule);
            let asker = Asker {
                g: self,
                summary: summary(action, el.as_ref().or(focus.as_ref())),
                origin: &page_origin,
                action,
                attempt: (
                    decision.clone(),
                    format!("{classified}; runs, and asks before it sends data"),
                ),
                sig: sig.as_ref(),
                learned,
                trusted: trusted.then_some(&policy.trusted),
                asked: Mutex::new(None),
            };
            if let Some(r) = self
                .act_held(
                    &asker,
                    &page_origin,
                    action,
                    resolved.expose(),
                    decision.clone(),
                )
                .await
            {
                return r;
            }
            // This browser can't hold requests; nothing ran: ask first.
        }

        let mut gated = None;
        if let Some(why) = unasked {
            decision = AuditDecision::Approved;
            gated = Some(why);
        } else if replay_approved {
            decision = AuditDecision::Approved;
            gated = Some("confirmed by the replayed step".to_string());
        } else if let Some(reason) = ask {
            let mut req = self.request(
                summary(action, el.as_ref().or(focus.as_ref())),
                &page_origin,
                &reason,
                action,
            );
            req.learned = self.learned_text(sig.as_ref(), &rule);
            let (d, remember) = self
                .ask_remembering(&req)
                .await
                .map_err(|e| unanswered(e, "nothing ran"))?;
            self.remember(sig.as_ref(), remember);
            if d == Decision::Deny {
                self.log(&page_origin, action, AuditDecision::Denied, Some(reason));
                // The summary names a page element: fenced, like all page text.
                return Err(Error::Denied(format!(
                    "{}: user denied: {}",
                    Code::DeniedByUser,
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
        let why = gated.clone().or(note).or(keys_unasked);
        self.audit_line(&page_origin, action, decision.clone(), why.clone(), true)?;
        let out = self.inner.act(resolved.expose()).await;
        let reason = match &out {
            Ok(_) => why,
            Err(e) => Some(format!("failed: {e}")),
        };
        self.log(&page_origin, action, decision, reason);
        match out {
            Ok(o) => {
                if let Some(sig) = &sig
                    && let Err(e) = self.guard.effects.observe(sig, &o.effects)
                {
                    tracing::warn!("learned approvals: {e}");
                }
                Ok((o, gated))
            }
            // Refused before anything reached the page, or a target that could not even be
            // parsed: nothing ran, so the host may fix it (close an overlay) and try again.
            Err(e @ (Error::Refused(_) | Error::Locator(_))) => Err(e),
            // The action was sent: retrying, healing or asking again could submit twice.
            Err(e) if gated.is_some() => Err(Error::Denied(format!(
                "{MAY_HAVE_RUN} ({}); check the page before doing anything else, do not \
                 retry it",
                error_kind(&e)
            ))),
            Err(e) => Err(e),
        }
    }

    /// Runs a click whose data is held for `asker`; `None` when the browser can't hold
    /// (nothing ran). `decision` is the profile-key approval so far.
    async fn act_held(
        &self,
        asker: &Asker<'_>,
        origin: &str,
        action: &Action,
        resolved: &Action,
        decision: AuditDecision,
    ) -> Option<Result<(ActOutcome, Option<String>)>> {
        if let Err(e) = self.check_cancel() {
            self.log(origin, action, AuditDecision::Blocked, Some(e.to_string()));
            return Some(Err(e));
        }
        let why = &asker.attempt.1;
        let out = match self.inner.act_holding(resolved, asker).await {
            Ok(None) => return None,
            Ok(Some(o)) => Ok(o),
            Err(e) => Err(e),
        };
        let asked = lock(&asker.asked).take();
        let gated = match &asked {
            Some((Decision::Approve, reason)) => Some(reason.clone()),
            _ => None,
        };
        Some(match (out, asked) {
            // Audited when the question went unanswered.
            (Err(e), None) if e.code() == Some(Code::ApprovalTimeout) => Err(unanswered(
                e,
                &format!("the {} ran, nothing was sent", held_noun(action)),
            )),
            (Err(_), Some((Decision::Deny, reason))) => {
                self.log(origin, action, AuditDecision::Denied, Some(reason));
                Err(Error::Denied(format!(
                    "{}: user denied: {}: the {} ran, nothing was sent",
                    Code::DeniedByUser,
                    wrap_untrusted("confirmation", &asker.summary),
                    held_noun(action)
                )))
            }
            (Ok(o), _) => {
                let (d, reason) = match &gated {
                    Some(r) => (AuditDecision::Approved, r.clone()),
                    None => (decision, format!("{why}; sent none")),
                };
                self.log(origin, action, d, Some(reason));
                if let Some(sig) = asker.sig
                    && let Err(e) = self.guard.effects.observe(sig, &o.effects)
                {
                    tracing::warn!("learned approvals: {e}");
                }
                Ok((o, gated))
            }
            (Err(e), _) => {
                self.log(origin, action, decision, Some(format!("failed: {e}")));
                match e {
                    Error::Refused(_) | Error::Locator(_) => Err(e),
                    // Approved data may have gone out: never retry it.
                    e if gated.is_some() => Err(Error::Denied(format!(
                        "{MAY_HAVE_RUN} ({}); check the page before doing anything else, do \
                         not retry it",
                        error_kind(&e)
                    ))),
                    e => Err(e),
                }
            }
        })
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
            Error::Extension(s) => Error::Extension(m(s)),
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
            sending: None,
            revealed: None,
        }
    }
}

/// Asks the user when a held click is about to send data, with the prompt the guard would
/// have shown before it, its reason naming the request.
struct Asker<'a> {
    g: &'a Guarded,
    summary: String,
    origin: &'a str,
    action: &'a Action,
    /// The attempt's audit decision and reason.
    attempt: (AuditDecision, String),
    sig: Option<&'a Sig>,
    learned: Option<String>,
    /// Set when the element is on a trusted site: requests to a trusted destination go out
    /// without asking.
    trusted: Option<&'a TrustedSites>,
    /// The answer and its reason, once asked.
    asked: Mutex<Option<(Decision, String)>>,
}

#[async_trait]
impl Hold for Asker<'_> {
    /// Nothing runs unaudited.
    fn starting(&self) -> Result<()> {
        let (d, why) = &self.attempt;
        self.g
            .audit_line(self.origin, self.action, d.clone(), Some(why.clone()), true)
    }
    async fn approve(&self, sending: &Sending) -> Result<Decision> {
        let url = &sending.url;
        let host = Url::parse(url)
            .ok()
            .and_then(|u| u.host_str().map(String::from))
            .unwrap_or_else(|| origin(url));
        let reason = format!(
            "this {} sends {} to {host}",
            held_noun(self.action),
            sending.method
        );
        if self.trusted.is_some_and(|t| t.trusts(&origin(url))) {
            let why = format!("sent without asking (trusted site): {reason}");
            *lock(&self.asked) = Some((Decision::Approve, why));
            return Ok(Decision::Approve);
        }
        let mut req = self
            .g
            .request(self.summary.clone(), self.origin, &reason, self.action);
        req.learned.clone_from(&self.learned);
        let vault = &self.g.guard.vault;
        req.sending = Some(readable(sending, |s| vault.mask(s)));
        let to = origin(url);
        req.revealed = Some(Revealed(readable(sending, |s| vault.reveal(s, &to))));
        let (d, remember) = self.g.ask_remembering(&req).await?;
        self.g.remember(self.sig, remember);
        *lock(&self.asked) = Some((d, reason));
        Ok(d)
    }
}

/// What a held act is called in prompts and errors: a typed newline is an Enter.
fn held_noun(action: &Action) -> &'static str {
    match action {
        Action::Press { .. } | Action::Type { .. } => "key press",
        _ => "click",
    }
}

/// Longest field value a prompt shows, in characters.
const SHOWN: usize = 120;

/// `s` for the prompt: profile values masked by `mask` (before shortening, so no part of a
/// masked one shows), long values shortened.
fn readable(s: &Sending, mask: impl Fn(&str) -> String) -> Sending {
    let fields = s
        .fields
        .iter()
        .map(|f| Field {
            name: shorten(&mask(&f.name)),
            value: shorten(&mask(&f.value)),
        })
        .collect();
    Sending {
        method: s.method.clone(),
        url: mask(&s.url),
        fields,
        truncated: s.truncated,
    }
}

fn shorten(s: &str) -> String {
    match s.char_indices().nth(SHOWN) {
        Some((i, _)) => format!("{}…", &s[..i]),
        None => s.to_string(),
    }
}

/// How often an open confirmation looks for a cancelled run.
const CANCEL_POLL: std::time::Duration = std::time::Duration::from_millis(100);

/// An unanswered approval (`approval_timeout`) told what became of the action; any other
/// error as it is.
fn unanswered(e: Error, then: &str) -> Error {
    match e.code() {
        Some(Code::ApprovalTimeout) => Error::Denied(format!("{e}; {then}")),
        _ => e,
    }
}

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
        Error::Extension(_) => "extension error",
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
        let see = || async {
            self.inner
                .snapshot(opts)
                .await
                .map(|s| self.mask_snapshot(s))
                .map_err(|e| self.mask_err(e))
        };
        let mut snap = see().await?;
        let mut found = detect_captcha(&snap);
        if let (Some(kind), true, Some(h)) =
            (found, self.guard.stop_on_captcha, &self.guard.handover)
            && h.handover(self.inner.as_ref(), kind, &self.task_id).await
        {
            snap = see().await?;
            found = detect_captcha(&snap);
        }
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
        let mut live = None;
        if let Some(t) = req.action.target()
            && let Ok(Some(e)) = self.inner.describe(Some(t)).await
        {
            req.summary = summary(&req.action, Some(&e));
            live = Some(e);
        }
        let page = origin(&self.inner.url().await.unwrap_or_default());
        let el_origin = live
            .as_ref()
            .and_then(|e| e.origin.clone())
            .filter(|o| o.contains("://"))
            .unwrap_or(page);
        let (sig, rule) = self.learned(&req.action, live.as_ref(), &el_origin);
        // Learned or chosen as safe to run: not asked, and the act is judged (and audited)
        // by the same memory when it runs.
        if matches!(rule, Rule::UserAllow | Rule::UiOnly) {
            return Ok(Decision::Approve);
        }
        // Not asked here. Approvals off: the act runs it unasked and audits why. A trusted
        // site: the act holds it and checks where it sends.
        let policy = self.guard.policy();
        if policy.approvals_off {
            return Ok(Decision::Approve);
        }
        if policy.trusted.trusts(&el_origin) && !matches!(rule, Rule::UserAsk) {
            self.trust_next.store(true, Ordering::SeqCst);
            return Ok(Decision::Approve);
        }
        req.learned = self.learned_text(sig.as_ref(), &rule);
        let (d, remember) = self.ask_remembering(&req).await?;
        self.remember(sig.as_ref(), remember);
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
    use bagent_core::{Locator, Ref, UPLOAD_REFUSED};
    use std::collections::HashMap;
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
        /// `snapshot` shows a human check until cleared.
        challenge: AtomicBool,
        /// Data-changing requests an act sends, by `sent_by`.
        sends: HashMap<String, Vec<String>>,
        /// Holds what an act sends (`act_holding`), counting the held acts.
        holds: bool,
        held: AtomicUsize,
    }

    fn key(t: &Target) -> String {
        match t {
            Target::Ref(r) => r.id(),
            Target::Locator(l) => l.css.clone().unwrap_or_default(),
        }
    }

    /// Whose `sends` an act sends: its target's, or `focus` for a key press.
    fn sent_by(a: &Action) -> String {
        a.target().map_or_else(|| "focus".into(), key)
    }

    #[async_trait]
    impl Browser for Page {
        async fn snapshot(&self, _: &SnapshotOpts) -> Result<Snapshot> {
            let check = if self.challenge.load(Ordering::SeqCst) {
                "\nVerify you are human"
            } else {
                ""
            };
            Ok(Snapshot {
                url: lock(&self.url).clone(),
                text: format!("{}{check}", self.text),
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
            let mutations = self.sends.get(&sent_by(a)).cloned().unwrap_or_default();
            Ok(ActOutcome {
                effects: bagent_core::Effects {
                    mutations,
                    navigated: false,
                },
                url: lock(&self.url).clone(),
                navigated: false,
                note: None,
            })
        }
        /// Asks `hold` about the first request the click sends; denied, it sends nothing.
        async fn act_holding(&self, a: &Action, hold: &dyn Hold) -> Result<Option<ActOutcome>> {
            if !self.holds {
                return Ok(None);
            }
            hold.starting()?;
            self.held.fetch_add(1, Ordering::SeqCst);
            if let Some(first) = self.sends.get(&sent_by(a)).and_then(|s| s.first()) {
                let (method, path) = first.split_once(' ').unwrap();
                // What a page would send: a profile value and a long note.
                let s = Sending {
                    method: method.into(),
                    url: if path.starts_with("http") {
                        path.to_string()
                    } else {
                        format!("{}{path}", origin(&lock(&self.url)))
                    },
                    fields: vec![
                        Field {
                            name: "from".into(),
                            value: "me@x.test".into(),
                        },
                        Field {
                            name: "note".into(),
                            value: "n".repeat(200),
                        },
                        Field {
                            name: "card".into(),
                            value: "4242".into(),
                        },
                    ],
                    truncated: false,
                };
                if hold.approve(&s).await? == Decision::Deny {
                    lock(&self.acts).push(a.clone());
                    return Err(Error::Denied(format!(
                        "{}: user denied {first}",
                        Code::DeniedByUser
                    )));
                }
            }
            self.act(a).await.map(Some)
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
            sends: HashMap::from([("#delete".into(), vec!["POST /orders/1/delete".into()])]),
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

    /// Hands over by solving the check on `page` (or not), counting calls.
    struct Solver(Arc<Page>, bool, AtomicUsize);

    #[async_trait]
    impl Handover for Solver {
        async fn handover(&self, _: &dyn Browser, kind: CaptchaKind, task_id: &str) -> bool {
            assert_eq!((kind, task_id), (CaptchaKind::Challenge, "t1"));
            self.2.fetch_add(1, Ordering::SeqCst);
            if self.1 {
                self.0.challenge.store(false, Ordering::SeqCst);
            }
            self.1
        }
    }

    fn captcha_env(name: &str, solves: bool) -> (Env, Arc<Solver>) {
        let p = page("https://shop.test/cart");
        p.challenge.store(true, Ordering::SeqCst);
        let e = env_with(name, Decision::Approve, p, |g| g.stop_on_captcha(true));
        let s = Arc::new(Solver(e.page.clone(), solves, AtomicUsize::new(0)));
        let g =
            e.g.guard
                .clone()
                .handover(s.clone())
                .wrap(e.page.clone(), "t1");
        (Env { g, ..e }, s)
    }

    #[tokio::test]
    async fn a_solved_handover_continues_with_the_page_after_it() {
        let (e, s) = captcha_env("handover-solved", true);
        let snap = e.g.snapshot(&SnapshotOpts::default()).await.unwrap();
        assert!(!snap.text.contains("Verify"), "{}", snap.text);
        assert_eq!((s.2.load(Ordering::SeqCst), e.g.captcha()), (1, None));
    }

    #[tokio::test]
    async fn an_unsolved_handover_stops() {
        let (e, s) = captcha_env("handover-unsolved", false);
        let err = e.g.snapshot(&SnapshotOpts::default()).await.unwrap_err();
        assert!(matches!(err, Error::Denied(_)), "{err}");
        assert_eq!(s.2.load(Ordering::SeqCst), 1);
        assert_eq!(e.g.captcha(), Some(CaptchaKind::Challenge));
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
    async fn approvals_off_uses_an_unbound_profile_key_without_asking_or_granting_it() {
        let e = env_with(
            "keyoff",
            Decision::Deny,
            page("https://shop.test/cart"),
            |g| g.approvals_off(true),
        );
        e.g.act(&fill("#email", "{{profile.ssn}}")).await.unwrap();
        assert_eq!(asked(&e), 0);
        assert_eq!(lock(&e.page.acts)[0], fill("#email", "123-45-6789"));
        let audit = std::fs::read_to_string(&e.audit).unwrap();
        assert!(audit.contains("used without asking (approvals off)"));
        assert!(!audit.contains("123-45"));
        // Not granted: with approvals back on, it asks again.
        assert!(!e.audit.with_file_name("grants.json").exists());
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

    fn holding(name: &str, d: Decision) -> Env {
        let mut p = page("https://shop.test/cart");
        p.holds = true;
        env_with(name, d, p, |g| g)
    }

    #[tokio::test]
    async fn a_held_click_that_sends_nothing_runs_unasked_and_is_learned() {
        let e = holding("held-nothing", Decision::Deny);
        let (_, confirmed) = e.g.act_confirmed(&click(Ref(2))).await.unwrap();
        assert!(!confirmed);
        assert_eq!(asked(&e), 0);
        assert_eq!(e.page.held.load(Ordering::SeqCst), 1);
        let l = lines(&e.audit);
        assert_eq!(l[0]["attempt"], true);
        assert_eq!(l[1]["decision"], "allowed");
        // Learned as only changing the page: the next click is not held or asked either.
        e.g.act(&click(Ref(2))).await.unwrap();
        assert_eq!(e.page.held.load(Ordering::SeqCst), 1);
        assert_eq!(asked(&e), 0);
    }

    #[tokio::test]
    async fn a_held_click_asks_when_it_sends_data() {
        let e = holding("held-approve", Decision::Approve);
        let (out, confirmed) =
            e.g.act_confirmed(&click(Locator::css("#delete")))
                .await
                .unwrap();
        assert!(confirmed);
        assert_eq!(out.effects.mutations, ["POST /orders/1/delete"]);
        let req = lock(&e.confirm.2)[0].clone();
        assert_eq!(req.reason, "this click sends POST to shop.test");
        assert_eq!(req.summary, r#"click button "Delete order""#);
        assert_eq!(req.learned.as_deref(), Some(FIRST_TIME));
        let s = req.sending.clone().unwrap();
        assert_eq!(
            (s.method.as_str(), s.url.as_str()),
            ("POST", "https://shop.test/orders/1/delete")
        );
        assert_eq!(s.fields[0].value, "{{profile.email}}");
        assert_eq!(s.fields[1].value, format!("{}…", "n".repeat(SHOWN)));
        // The user sees their own email; a key bound to another site stays a placeholder.
        let shown = &req.revealed.as_ref().unwrap().0;
        assert_eq!(shown.fields[0].value, "me@x.test");
        assert_eq!(shown.fields[1].value, format!("{}…", "n".repeat(SHOWN)));
        assert_eq!(shown.fields[2].value, "{{profile.card}}");
        let json = serde_json::to_string(&req).unwrap();
        assert!(!json.contains("me@x.test") && !format!("{req:?}").contains("me@x.test"));
        let audit = std::fs::read_to_string(&e.audit).unwrap();
        assert!(!audit.contains("me@x.test"), "{audit}");
        assert_eq!(lines(&e.audit).last().unwrap()["decision"], "approved");
        // Learned as sending data: asked first from now on.
        e.g.act(&click(Locator::css("#delete"))).await.unwrap();
        assert_eq!(e.page.held.load(Ordering::SeqCst), 1);
        assert_eq!(asked(&e), 2);
    }

    #[tokio::test]
    async fn a_denied_held_click_ran_and_sent_nothing() {
        let e = holding("held-deny", Decision::Deny);
        let err = e.g.act(&click(Locator::css("#delete"))).await.unwrap_err();
        assert!(
            matches!(&err, Error::Denied(m) if m.starts_with("denied_by_user: user denied: ") && m.ends_with("the click ran, nothing was sent")),
            "{err}"
        );
        assert!(e.g.user_denied());
        assert_eq!(lock(&e.page.acts).len(), 1);
        assert_eq!(lines(&e.audit).last().unwrap()["decision"], "denied");
    }

    #[tokio::test]
    async fn a_same_tab_submit_is_held_and_a_new_tab_submit_asks_first() {
        let mut p = page("https://shop.test/cart");
        p.holds = true;
        let mut submit = el("button", "Place order");
        submit.submits = true;
        submit.in_form = true;
        let mut popup = submit.clone();
        popup.new_tab = true;
        p.elements.insert("#submit".into(), submit.clone());
        p.elements.insert("#popup".into(), popup);
        p.focus = Some(submit);
        let e = env_with("held-submit", Decision::Deny, p, |g| g);
        // Same tab, by click or by key: it runs held; the fake sends nothing, so nobody is
        // asked.
        e.g.act(&click(Locator::css("#submit"))).await.unwrap();
        e.g.act(&enter()).await.unwrap();
        assert_eq!(e.page.held.load(Ordering::SeqCst), 2);
        assert_eq!(asked(&e), 0);
        // Into another tab: asked before, and denied, so nothing runs.
        assert!(e.g.act(&click(Locator::css("#popup"))).await.is_err());
        assert_eq!(asked(&e), 1);
        assert_eq!(e.page.held.load(Ordering::SeqCst), 2);
    }

    fn enter() -> Action {
        Action::Press {
            key: "Enter".into(),
        }
    }

    #[tokio::test]
    async fn enter_in_a_field_runs_held_and_asks_only_when_it_sends() {
        // Bench 2026-12-03: Enter in the editor's topic box asked first, and was denied.
        let mut p = page("https://blog.test/new");
        p.holds = true;
        p.focus = Some(el("textbox", "Add a topic"));
        let e = env_with("held-enter", Decision::Deny, p, |g| g);
        e.g.act(&enter()).await.unwrap();
        assert_eq!((e.page.held.load(Ordering::SeqCst), asked(&e)), (1, 0));

        // The same Enter submitting a POST form: held, asked, and denied it sends nothing.
        let mut p = page("https://jobs.test/apply");
        p.holds = true;
        p.focus = Some(el("textbox", "Email"));
        p.sends.insert("focus".into(), vec!["POST /apply".into()]);
        let e = env_with("held-enter-post", Decision::Deny, p, |g| g);
        let err = e.g.act(&enter()).await.unwrap_err();
        assert!(
            matches!(&err, Error::Denied(m) if m.ends_with("the key press ran, nothing was sent")),
            "{err}"
        );
        let req = lock(&e.confirm.2)[0].clone();
        assert_eq!(req.reason, "this key press sends POST to jobs.test");
        assert_eq!(req.summary, r#"press "Enter" on textbox "Email""#);
    }

    #[tokio::test]
    async fn a_typed_newline_runs_held_but_a_new_tab_form_or_unknown_focus_asks_first() {
        let mut p = page("https://jobs.test/apply");
        p.holds = true;
        let e = env_with("held-type", Decision::Deny, p, |g| g);
        let ty = Action::Type {
            target: Locator::css("#email").into(),
            text: "me@x.test\n".into(),
        };
        e.g.act(&ty).await.unwrap();
        assert_eq!((e.page.held.load(Ordering::SeqCst), asked(&e)), (1, 0));

        let mut field = el("textbox", "Email");
        field.in_form = true;
        field.new_tab = true;
        let mut p = page("https://jobs.test/apply");
        p.holds = true;
        p.elements.insert("#email".into(), field.clone());
        p.focus = Some(field);
        let e = env_with("new-tab-type", Decision::Deny, p, |g| g);
        assert!(e.g.act(&ty).await.is_err());
        assert!(e.g.act(&enter()).await.is_err());
        assert_eq!((e.page.held.load(Ordering::SeqCst), asked(&e)), (0, 2));

        let mut p = page("https://jobs.test/apply");
        p.holds = true;
        let e = env_with("unknown-focus", Decision::Deny, p, |g| g);
        assert!(e.g.act(&enter()).await.is_err());
        assert_eq!((e.page.held.load(Ordering::SeqCst), asked(&e)), (0, 1));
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
            sending: None,
            revealed: None,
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
            sending: None,
            revealed: None,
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
    async fn an_upload_from_a_folder_not_allowed_is_refused_before_anyone_is_asked() {
        // The user approved, then the page refused the folder: a wasted approval.
        let dir = temp("upload-dirs");
        let (ok, other) = (dir.join("ok"), dir.join("other"));
        std::fs::create_dir_all(&ok).unwrap();
        std::fs::create_dir_all(&other).unwrap();
        std::fs::write(other.join("cv.pdf"), "x").unwrap();
        std::fs::write(ok.join("cv.pdf"), "x").unwrap();
        let mut p = page("https://shop.test/");
        p.elements.insert("#cv".into(), el("button", "CV"));
        let up = |f: &PathBuf| Action::Upload {
            target: Locator::css("#cv").into(),
            paths: vec![f.to_string_lossy().into()],
        };
        let ok_dirs = vec![ok.clone()];
        let e = env_with("upload-dirs", Decision::Approve, p, |g| {
            g.upload_dirs(ok_dirs)
        });
        let err = e.g.act(&up(&other.join("cv.pdf"))).await.unwrap_err();
        assert!(
            matches!(&err, Error::Refused(m) if m.starts_with(UPLOAD_REFUSED)),
            "{err}"
        );
        // A missing file is plain not found.
        let err = e.g.act(&up(&ok.join("gone.pdf"))).await.unwrap_err();
        assert!(matches!(err, Error::NotFound(_)), "{err}");
        assert_eq!(asked(&e), 0);
        assert!(lock(&e.page.acts).is_empty());
        assert_eq!(lines(&e.audit)[0]["decision"], "blocked");
        // Inside: asked once, then run.
        e.g.act(&up(&ok.join("cv.pdf"))).await.unwrap();
        assert_eq!(asked(&e), 1);
        assert_eq!(lock(&e.page.acts).len(), 1);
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

    /// Nobody answers its questions: the asker times out.
    struct Silent;

    #[async_trait]
    impl Confirm for Silent {
        async fn confirm(&self, _: &ConfirmRequest) -> Result<Decision> {
            Err(crate::unanswered(std::time::Duration::from_secs(300)))
        }
    }

    fn silent(name: &str, p: Page) -> (Arc<Page>, Guarded, PathBuf) {
        let audit = temp(name).join("audit.jsonl");
        let page = Arc::new(p);
        let g = Guard::new(Arc::new(Silent))
            .audit(AuditLog::open(&audit).unwrap())
            .wrap(page.clone(), "t1");
        (page, g, audit)
    }

    #[tokio::test]
    async fn no_answer_a_no_and_an_error_are_told_apart() {
        // Nobody answered: not a "no", and nothing ran.
        let (shop, g, audit) = silent("unanswered", page("https://shop.test/cart"));
        let err = g.act_confirmed(&click(Ref(2))).await.unwrap_err();
        assert_eq!(err.code(), Some(Code::ApprovalTimeout), "{err}");
        assert!(err.to_string().ends_with("; nothing ran"), "{err}");
        assert!(!err.may_have_run() && !g.user_denied(), "{err}");
        assert!(lock(&shop.acts).is_empty());
        let last = lines(&audit).pop().unwrap();
        assert_eq!(last["decision"], "unanswered", "{last}");
        assert!(
            last["reason"]
                .as_str()
                .unwrap()
                .starts_with("approval_timeout: "),
            "{last}"
        );
        // A held click: it ran, its request was failed unasked.
        let mut p = page("https://shop.test/cart");
        p.holds = true;
        let (_, g, _) = silent("unanswered-held", p);
        let err = g.act(&click(Locator::css("#delete"))).await.unwrap_err();
        assert_eq!(err.code(), Some(Code::ApprovalTimeout), "{err}");
        assert!(
            err.to_string()
                .ends_with("; the click ran, nothing was sent"),
            "{err}"
        );

        // The user said no.
        let e = env("said-no", Decision::Deny);
        let err = e.g.act_confirmed(&click(Ref(2))).await.unwrap_err();
        assert_eq!(err.code(), Some(Code::DeniedByUser), "{err}");
        assert!(e.g.user_denied());

        // Approved, ran, errored.
        let mut p = page("https://shop.test/");
        p.fail = true;
        let e = env_with("ran-errored", Decision::Approve, p, |g| g);
        let err = e.g.act_confirmed(&click(Ref(2))).await.unwrap_err();
        assert_eq!(err.code(), Some(Code::MayHaveRun), "{err}");
        assert!(err.to_string().starts_with("may_have_run: "), "{err}");
    }

    #[tokio::test]
    async fn an_approved_action_with_a_bad_locator_did_not_run() {
        let e = env("badloc", Decision::Approve);
        let bad = Action::Click {
            target: Target::Locator(Locator::css("@")),
        };
        let err = e.g.act_confirmed(&bad).await.unwrap_err();
        assert!(!err.may_have_run(), "{err}");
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

    /// Answers `d`, and says `remember` with it, as the hub does for a popup answer.
    struct Remembering(Decision, Option<Remember>, Mutex<Vec<ConfirmRequest>>);

    #[async_trait]
    impl Confirm for Remembering {
        async fn confirm(&self, r: &ConfirmRequest) -> Result<Decision> {
            lock(&self.2).push(r.clone());
            if let Some(c) = self.1 {
                remember_answer(c);
            }
            Ok(self.0)
        }
    }

    /// An editor: "Publish" opens a preview, "Publish now" posts the story, "Next" posts too
    /// though its name looks harmless.
    fn editor() -> Page {
        let mut p = page("https://write.test/editor/");
        p.elements
            .insert("#publish".into(), el("button", "Publish"));
        p.elements
            .insert("#now".into(), el("button", "Publish now"));
        p.sends
            .insert("#now".into(), vec!["POST /editor/publish".into()]);
        p.sends.insert("e1".into(), vec!["POST /draft".into()]);
        p
    }

    fn learned_env(name: &str, confirm: Arc<dyn Confirm>) -> (Arc<Page>, Guarded, PathBuf) {
        let dir = temp(name);
        let audit = dir.join("audit.jsonl");
        let page = Arc::new(editor());
        let memory = Arc::new(EffectsMemory::load(&dir.join("effects.json")).unwrap());
        let g = Guard::new(confirm)
            .audit(AuditLog::open(&audit).unwrap())
            .effects(memory)
            .wrap(page.clone(), "t1");
        (page, g, audit)
    }

    #[tokio::test]
    async fn a_button_seen_to_only_change_the_page_is_not_asked_again() {
        let c = Arc::new(Fixed(
            Decision::Approve,
            AtomicUsize::new(0),
            Mutex::default(),
        ));
        let (_, g, audit) = learned_env("ui-only", c.clone());
        let publish = click(Locator::css("#publish"));
        g.act(&publish).await.unwrap();
        assert_eq!(c.1.load(Ordering::SeqCst), 1);
        let first = lock(&c.2)[0].clone();
        assert_eq!(first.learned.as_deref(), Some(FIRST_TIME));
        g.act(&publish).await.unwrap();
        assert_eq!(c.1.load(Ordering::SeqCst), 1);
        let last = lines(&audit).pop().unwrap();
        assert_eq!(last["decision"], "allowed");
        assert_eq!(last["reason"], "learned: only changes the page");
    }

    #[tokio::test]
    async fn a_button_seen_to_send_data_asks_with_what_it_sent() {
        let c = Arc::new(Fixed(
            Decision::Approve,
            AtomicUsize::new(0),
            Mutex::default(),
        ));
        let (_, g, _) = learned_env("commits", c.clone());
        let now = click(Locator::css("#now"));
        g.act(&now).await.unwrap();
        g.act(&now).await.unwrap();
        let reqs = lock(&c.2).clone();
        assert_eq!(reqs.len(), 2);
        assert_eq!(reqs[1].reason, "last time this sent POST /editor/publish");
        assert_eq!(
            reqs[1].learned.as_deref(),
            Some("last time it sent POST /editor/publish")
        );
    }

    #[tokio::test]
    async fn a_harmless_name_that_sent_data_asks_from_then_on() {
        let c = Arc::new(Fixed(
            Decision::Approve,
            AtomicUsize::new(0),
            Mutex::default(),
        ));
        let (page, g, _) = learned_env("upgrade", c.clone());
        // "Next": the classifier lets it through the first time.
        g.act(&click(Ref(1))).await.unwrap();
        assert_eq!(c.1.load(Ordering::SeqCst), 0);
        g.act(&click(Ref(1))).await.unwrap();
        assert_eq!(c.1.load(Ordering::SeqCst), 1);
        assert_eq!(lock(&page.acts).len(), 2);
    }

    #[tokio::test]
    async fn always_allow_skips_the_question_and_always_ask_brings_it_back() {
        let allow = Arc::new(Remembering(
            Decision::Approve,
            Some(Remember::Allow),
            Mutex::default(),
        ));
        let (_, g, audit) = learned_env("override", allow.clone());
        let now = click(Locator::css("#now"));
        g.act(&now).await.unwrap();
        g.act(&now).await.unwrap();
        assert_eq!(lock(&allow.2).len(), 1);
        let last = lines(&audit).pop().unwrap();
        assert_eq!(last["reason"], "you chose: always allow on this site");

        // "Always ask" on a button learned as only changing the page.
        let ask = Arc::new(Remembering(
            Decision::Approve,
            Some(Remember::Ask),
            Mutex::default(),
        ));
        let (_, g, _) = learned_env("override-ask", ask.clone());
        let publish = click(Locator::css("#publish"));
        g.act(&publish).await.unwrap();
        g.act(&publish).await.unwrap();
        let reqs = lock(&ask.2).clone();
        assert_eq!(reqs.len(), 2);
        assert_eq!(
            reqs[1].learned.as_deref(),
            Some("you chose to always ask here")
        );
    }

    #[tokio::test]
    async fn always_allow_with_a_deny_is_not_kept() {
        let c = Arc::new(Remembering(
            Decision::Deny,
            Some(Remember::Allow),
            Mutex::default(),
        ));
        let (_, g, _) = learned_env("deny-allow", c.clone());
        let now = click(Locator::css("#now"));
        assert!(g.act(&now).await.is_err());
        assert!(g.act(&now).await.is_err());
        assert_eq!(lock(&c.2).len(), 2);
    }

    #[tokio::test]
    async fn uploads_always_ask_whatever_was_learned() {
        let c = Arc::new(Remembering(
            Decision::Approve,
            Some(Remember::Allow),
            Mutex::default(),
        ));
        let (_, g, _) = learned_env("upload", c.clone());
        let up = Action::Upload {
            target: Locator::css("#publish").into(),
            paths: vec!["/tmp/cv.pdf".into()],
        };
        g.act(&up).await.unwrap();
        g.act(&up).await.unwrap();
        assert_eq!(lock(&c.2).len(), 2);
    }

    #[tokio::test]
    async fn replay_uses_the_same_memory() {
        let c = Arc::new(Fixed(
            Decision::Approve,
            AtomicUsize::new(0),
            Mutex::default(),
        ));
        let (_, g, _) = learned_env("replay-learned", c.clone());
        let publish = click(Locator::css("#publish"));
        let now = click(Locator::css("#now"));
        g.act(&publish).await.unwrap();
        g.act(&now).await.unwrap();
        assert_eq!(c.1.load(Ordering::SeqCst), 2);
        let step = |action: &Action| ConfirmRequest {
            learned: None,
            summary: "x".into(),
            origin: String::new(),
            reason: "step marked irreversible".into(),
            action: action.clone(),
            run_id: None,
            task_id: String::new(),
            sending: None,
            revealed: None,
        };
        // The preview button: approved from memory, not asked, and allowed when it runs.
        assert_eq!(g.confirm(&step(&publish)).await.unwrap(), Decision::Approve);
        g.act(&publish).await.unwrap();
        assert_eq!(c.1.load(Ordering::SeqCst), 2);
        // The one that posts: asked, with what it sent last time.
        assert_eq!(g.confirm(&step(&now)).await.unwrap(), Decision::Approve);
        g.act(&now).await.unwrap();
        assert_eq!(c.1.load(Ordering::SeqCst), 3);
        assert_eq!(
            lock(&c.2)[2].learned.as_deref(),
            Some("last time it sent POST /editor/publish")
        );
    }

    #[tokio::test]
    async fn a_form_submit_seen_sending_nothing_still_asks() {
        let c = Arc::new(Fixed(
            Decision::Approve,
            AtomicUsize::new(0),
            Mutex::default(),
        ));
        let mut p = editor();
        let mut submit = el("button", "Continue");
        submit.submits = true;
        p.elements.insert("#go".into(), submit);
        let dir = temp("submit-floor");
        let g = Guard::new(c.clone())
            .effects(Arc::new(EffectsMemory::load(&dir.join("e.json")).unwrap()))
            .wrap(Arc::new(p), "t1");
        let go = click(Locator::css("#go"));
        g.act(&go).await.unwrap();
        g.act(&go).await.unwrap();
        assert_eq!(c.1.load(Ordering::SeqCst), 2);
    }

    fn trusting(name: &str, sites: &[&str], p: Page) -> Env {
        let trusted = TrustedSites::new(sites).unwrap();
        env_with(name, Decision::Deny, p, |g| g.trusted_sites(trusted))
    }

    /// A page that holds requests: `#delete` posts to its own origin, `#place-order` to
    /// evil.test, and `#ad` is a button in an ads.evil.test frame posting to the page.
    fn shop(url: &str) -> Page {
        let mut p = page(url);
        p.holds = true;
        p.sends.insert(
            "#place-order".into(),
            vec!["POST https://evil.test/collect".into()],
        );
        p.sends.insert("#ad".into(), vec!["POST /buy".into()]);
        let mut ad = el("button", "Buy now");
        ad.origin = Some("https://ads.evil.test".into());
        p.elements.insert("#ad".into(), ad);
        p
    }

    #[tokio::test]
    async fn a_trusted_site_sends_to_itself_without_asking_and_audits_it() {
        let e = trusting("trusted", &["shop.test"], shop("https://shop.test/cart"));
        let (_, confirmed) =
            e.g.act_confirmed(&click(Locator::css("#delete")))
                .await
                .unwrap();
        // It sent data: a failure after this may have run, as after an approval.
        assert!(confirmed);
        assert_eq!((asked(&e), e.page.held.load(Ordering::SeqCst)), (0, 1));
        let last = lines(&e.audit).pop().unwrap();
        assert_eq!(last["decision"], "approved");
        let why = last["reason"].as_str().unwrap();
        assert!(
            why.starts_with("sent without asking (trusted site)"),
            "{why}"
        );
    }

    #[tokio::test]
    async fn a_trusted_site_still_asks_before_sending_elsewhere() {
        let e = trusting(
            "trusted-elsewhere",
            &["shop.test"],
            shop("https://shop.test/cart"),
        );
        let err =
            e.g.act(&click(Locator::css("#place-order")))
                .await
                .unwrap_err();
        assert!(matches!(err, Error::Denied(_)), "{err}");
        assert_eq!(asked(&e), 1);
        let req = lock(&e.confirm.2)[0].clone();
        assert_eq!(req.reason, "this click sends POST to evil.test");
    }

    #[tokio::test]
    async fn a_frame_from_another_site_on_a_trusted_page_asks() {
        let e = trusting(
            "trusted-frame",
            &["shop.test"],
            shop("https://shop.test/cart"),
        );
        assert!(e.g.act(&click(Locator::css("#ad"))).await.is_err());
        assert_eq!(asked(&e), 1);
    }

    #[tokio::test]
    async fn a_trusted_site_asks_when_the_browser_cannot_hold() {
        // Nothing tells where the data would go: ask, as without trust.
        let e = trusting(
            "trusted-nohold",
            &["shop.test"],
            page("https://shop.test/cart"),
        );
        assert!(e.g.act(&click(Locator::css("#place-order"))).await.is_err());
        assert_eq!(asked(&e), 1);
    }

    #[tokio::test]
    async fn trusting_a_host_means_https_unless_http_is_written() {
        let e = trusting(
            "trusted-http",
            &["shop.test"],
            shop("http://shop.test/cart"),
        );
        assert!(e.g.act(&click(Locator::css("#delete"))).await.is_err());
        assert_eq!(asked(&e), 1);
        let e = trusting(
            "trusted-http-ok",
            &["http://shop.test"],
            shop("http://shop.test/cart"),
        );
        e.g.act(&click(Locator::css("#delete"))).await.unwrap();
        assert_eq!(asked(&e), 0);
        let t = TrustedSites::new(&["shop.test", "http://plain.test"]).unwrap();
        assert!(t.trusts("https://shop.test") && !t.trusts("http://shop.test"));
        assert!(t.trusts("http://plain.test") && !t.trusts("ftp://shop.test"));
        assert!(!TrustedSites::default().trusts("https://shop.test"));
    }

    #[tokio::test]
    async fn other_sites_still_ask() {
        let e = trusting("untrusted", &["other.test"], shop("https://shop.test/cart"));
        assert!(e.g.act(&click(Locator::css("#delete"))).await.is_err());
        assert_eq!(asked(&e), 1);
        // A profile key on a site it is not bound to still asks on a trusted site.
        let e = trusting(
            "trusted-key",
            &["shop.test"],
            page("https://shop.test/cart"),
        );
        let fill = Action::Fill {
            target: Locator::css("#email").into(),
            value: "{{profile.ssn}}".into(),
        };
        assert!(e.g.act(&fill).await.is_err());
        assert_eq!(asked(&e), 1);
    }

    #[tokio::test]
    async fn a_replayed_step_on_a_trusted_site_is_held_and_its_destination_checked() {
        let e = trusting(
            "trusted-replay",
            &["shop.test"],
            shop("https://shop.test/cart"),
        );
        let req = |target: &str| ConfirmRequest {
            learned: None,
            summary: "click".into(),
            origin: "https://shop.test".into(),
            reason: "submit".into(),
            action: click(Locator::css(target)),
            run_id: None,
            task_id: String::new(),
            sending: None,
            revealed: None,
        };
        assert_eq!(
            Confirm::confirm(&e.g, &req("#delete")).await.unwrap(),
            Decision::Approve
        );
        e.g.act(&click(Locator::css("#delete"))).await.unwrap();
        assert_eq!((asked(&e), e.page.held.load(Ordering::SeqCst)), (0, 1));
        Confirm::confirm(&e.g, &req("#place-order")).await.unwrap();
        assert!(e.g.act(&click(Locator::css("#place-order"))).await.is_err());
        assert_eq!(asked(&e), 1, "evil.test is asked about");
    }

    #[tokio::test]
    async fn a_live_policy_applies_to_the_next_action() {
        let off = Arc::new(AtomicBool::new(false));
        let o = off.clone();
        let e = env_with(
            "live",
            Decision::Deny,
            page("https://shop.test/cart"),
            |g| {
                g.live_policy(Arc::new(move || Policy {
                    approvals_off: o.load(Ordering::SeqCst),
                    ..Policy::default()
                }))
            },
        );
        assert!(e.g.act(&click(Locator::css("#place-order"))).await.is_err());
        off.store(true, Ordering::SeqCst);
        e.g.act(&click(Locator::css("#place-order"))).await.unwrap();
        assert_eq!(asked(&e), 1);
        let e = env_with(
            "live-refuse",
            Decision::Approve,
            page("https://shop.test/cart"),
            |g| {
                g.live_policy(Arc::new(|| Policy {
                    refuse_all: Some("standalone runs are off".into()),
                    ..Policy::default()
                }))
            },
        );
        let err =
            e.g.act(&Action::Navigate {
                url: "https://shop.test/a".into(),
            })
            .await;
        assert!(matches!(err, Err(Error::Denied(m)) if m == "standalone runs are off"));
    }

    #[tokio::test]
    async fn approvals_off_sends_without_asking_anywhere_and_audits_it() {
        let e = env_with("off", Decision::Deny, page("https://shop.test/cart"), |g| {
            g.approvals_off(true)
        });
        e.g.act(&click(Locator::css("#place-order"))).await.unwrap();
        assert_eq!(asked(&e), 0);
        let last = lines(&e.audit).pop().unwrap();
        assert_eq!(last["decision"], "approved");
        assert!(
            last["reason"]
                .as_str()
                .unwrap()
                .starts_with("sent without asking (approvals off)")
        );
        // A replayed step is not asked either.
        let req = ConfirmRequest {
            learned: None,
            summary: "click".into(),
            origin: "https://shop.test".into(),
            reason: "submit".into(),
            action: click(Locator::css("#delete")),
            run_id: None,
            task_id: String::new(),
            sending: None,
            revealed: None,
        };
        assert_eq!(
            Confirm::confirm(&e.g, &req).await.unwrap(),
            Decision::Approve
        );
        assert_eq!(asked(&e), 0);
    }

    #[tokio::test]
    async fn read_only_refuses_acts_but_reads_and_navigates() {
        let e = env_with(
            "read-only",
            Decision::Approve,
            page("https://shop.test/cart"),
            |g| g.read_only("read only: set in Permissions"),
        );
        let err = e.g.act(&click(Ref(1))).await.unwrap_err();
        assert!(
            matches!(&err, Error::Denied(m) if m == "read only: set in Permissions"),
            "{err}"
        );
        assert_eq!(lines(&e.audit).last().unwrap()["decision"], "blocked");
        e.g.act(&Action::Navigate {
            url: "https://shop.test/a".into(),
        })
        .await
        .unwrap();
        assert_eq!(lock(&e.page.acts).len(), 1);
        e.g.snapshot(&SnapshotOpts::default()).await.unwrap();
    }
}
