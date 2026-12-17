//! Safety layer (ADR 0006): everything that sits between a proposed action and the browser.
//! Page text is fenced as untrusted, origins are allowlisted per task, irreversible actions
//! and captchas need out-of-band confirmation, secrets resolve only at action time, and every
//! decision lands in an append-only audit log.

mod allowlist;
mod audit;
mod captcha;
mod classify;
mod confirm;
mod effects;
mod guarded;
mod untrusted;
mod vault;

pub use allowlist::OriginAllowlist;
pub use audit::{AuditDecision, AuditEntry, AuditLog, ToolTiming};
pub use captcha::{CaptchaKind, detect_captcha};
pub use classify::{action_reason, irreversible_reason};
pub use confirm::{
    ChannelConfirm, NativeDialogConfirm, PendingConfirm, TtyConfirm, clean, clean_sending, preview,
    unanswered,
};
pub use effects::{EffectsMemory, Kind, Learned, LearnedEntry};
pub use guarded::{
    Guard, Guarded, Handover, Policy, TrustedSites, is_local_service, remember_answer,
};
pub use untrusted::wrap_untrusted;
pub use vault::{Resolved, Vault, VaultGrants};

/// Locks `m`, carrying on with the data if a holder panicked.
pub(crate) fn lock<T>(m: &std::sync::Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}
