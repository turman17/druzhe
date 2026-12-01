//! The safety layer around a `Browser` (ADR 0006). The agent and replay only ever see a
//! [`Guarded`] browser: it resolves vault placeholders at act time, enforces the origin
//! allowlist, writes the audit log and watches snapshots for captchas.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use bagent_core::{
    ActOutcome, Action, Browser, Confirm, ConfirmRequest, Decision, Error, Postcondition, Result,
    Snapshot, SnapshotOpts, Target,
};
use bagent_guard::{
    AuditDecision, AuditEntry, AuditLog, CaptchaKind, OriginAllowlist, Vault, detect_captcha,
};

/// Rules for one agent: who confirms, which origins, which profile, where to audit.
pub struct Guard {
    confirm: Arc<dyn Confirm>,
    allowlist: OriginAllowlist,
    vault: Option<Vault>,
    audit: Option<AuditLog>,
}

impl Guard {
    pub fn new(confirm: Arc<dyn Confirm>) -> Self {
        Self {
            confirm,
            allowlist: OriginAllowlist::default(),
            vault: None,
            audit: None,
        }
    }

    pub fn allowlist(mut self, allowlist: OriginAllowlist) -> Self {
        self.allowlist = allowlist;
        self
    }

    pub fn vault(mut self, vault: Vault) -> Self {
        self.vault = Some(vault);
        self
    }

    pub fn audit(mut self, log: AuditLog) -> Self {
        self.audit = Some(log);
        self
    }

    fn resolve(&self, s: &str) -> Result<String> {
        match &self.vault {
            Some(v) => Ok(v.resolve_str(s)?.expose().clone()),
            None if s.contains("{{") && s.contains("profile.") => {
                Err(Error::NotFound("no profile configured".into()))
            }
            None => Ok(s.to_string()),
        }
    }

    fn resolve_cond(&self, c: &Postcondition) -> Result<Postcondition> {
        Ok(match c {
            Postcondition::TextContains { target, text } => Postcondition::TextContains {
                target: target.clone(),
                text: self.resolve(text)?,
            },
            Postcondition::ValueEquals { target, value } => Postcondition::ValueEquals {
                target: target.clone(),
                value: self.resolve(value)?,
            },
            Postcondition::Any(cs) => Postcondition::Any(
                cs.iter()
                    .map(|c| self.resolve_cond(c))
                    .collect::<Result<_>>()?,
            ),
            Postcondition::All(cs) => Postcondition::All(
                cs.iter()
                    .map(|c| self.resolve_cond(c))
                    .collect::<Result<_>>()?,
            ),
            other => other.clone(),
        })
    }
}

/// A `Browser` behind the guard for one task. Also the `Confirm` replay uses, so an approved
/// irreversible step is audited as `approved`.
pub struct Guarded<'a> {
    inner: &'a dyn Browser,
    guard: &'a Guard,
    task_id: String,
    approved: AtomicBool,
    captcha: Mutex<Option<CaptchaKind>>,
}

impl<'a> Guarded<'a> {
    pub fn new(inner: &'a dyn Browser, guard: &'a Guard, task_id: &str) -> Self {
        Self {
            inner,
            guard,
            task_id: task_id.into(),
            approved: AtomicBool::new(false),
            captcha: Mutex::new(None),
        }
    }

    /// The captcha seen by the last snapshot, if any. That snapshot failed with `Denied`;
    /// callers stop and hand over.
    pub fn captcha(&self) -> Option<CaptchaKind> {
        *self.captcha.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Asks a human; the answer applies to the next `act`.
    pub async fn confirm_action(
        &self,
        action: &Action,
        summary: String,
        reason: String,
    ) -> Result<Decision> {
        let req = ConfirmRequest {
            summary,
            origin: origin(&self.inner.url().await?),
            reason,
            action: action.clone(),
            run_id: None,
            task_id: self.task_id.clone(),
        };
        let d = self.confirm(&req).await?;
        if d == Decision::Deny {
            self.audit(&req.origin, action, AuditDecision::Denied, Some(req.reason))?;
        }
        Ok(d)
    }

    pub fn audit(
        &self,
        origin: &str,
        action: &Action,
        decision: AuditDecision,
        reason: Option<String>,
    ) -> Result<()> {
        let Some(log) = &self.guard.audit else {
            return Ok(());
        };
        let mut e = AuditEntry::now(&self.task_id, origin, action, decision);
        e.reason = reason;
        log.record(&e)
    }

    fn resolve_action(&self, action: &Action) -> Result<Action> {
        match &self.guard.vault {
            Some(v) => Ok(v.resolve_action(action)?.expose().clone()),
            None => {
                let probe = serde_json::to_string(action)?;
                if probe.contains("{{") && probe.contains("profile.") {
                    return Err(Error::NotFound("no profile configured".into()));
                }
                Ok(action.clone())
            }
        }
    }
}

#[async_trait]
impl Browser for Guarded<'_> {
    async fn snapshot(&self, opts: &SnapshotOpts) -> Result<Snapshot> {
        let snap = self.inner.snapshot(opts).await?;
        let found = detect_captcha(&snap);
        *self.captcha.lock().unwrap_or_else(|p| p.into_inner()) = found;
        match found {
            Some(kind) => Err(Error::Denied(format!(
                "captcha ({kind:?}): hand over to the user"
            ))),
            None => Ok(snap),
        }
    }

    /// `action` may hold `{{profile.x}}`; it is resolved here, after the allowlist check on
    /// the resolved form, and the audit log gets the unresolved one.
    async fn act(&self, action: &Action) -> Result<ActOutcome> {
        let page = self.inner.url().await?;
        let origin = origin(&page);
        let approved = self.approved.swap(false, Ordering::SeqCst);
        let checked = self.resolve_action(action).and_then(|live| {
            self.guard
                .allowlist
                .check_action(&page, &live)
                .map(|_| live)
        });
        let live = match checked {
            Ok(live) => live,
            Err(e) => {
                self.audit(&origin, action, AuditDecision::Blocked, Some(e.to_string()))?;
                return Err(Error::Denied(e.to_string()));
            }
        };
        let decision = if approved {
            AuditDecision::Approved
        } else {
            AuditDecision::Allowed
        };
        self.audit(&origin, action, decision, None)?;
        self.inner.act(&live).await
    }

    async fn read_text(&self, scope: Option<&Target>) -> Result<String> {
        self.inner.read_text(scope).await
    }

    async fn url(&self) -> Result<String> {
        self.inner.url().await
    }

    async fn check(&self, cond: &Postcondition) -> Result<bool> {
        self.inner.check(&self.guard.resolve_cond(cond)?).await
    }
}

#[async_trait]
impl Confirm for Guarded<'_> {
    async fn confirm(&self, req: &ConfirmRequest) -> Result<Decision> {
        let d = self.guard.confirm.confirm(req).await?;
        self.approved
            .store(d == Decision::Approve, Ordering::SeqCst);
        Ok(d)
    }
}

/// `scheme://host[:port]`, or the input when it has no scheme.
pub(crate) fn origin(url: &str) -> String {
    match url.split_once("://") {
        Some((scheme, rest)) => {
            let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
            format!("{scheme}://{host}")
        }
        None => url.to_string(),
    }
}
