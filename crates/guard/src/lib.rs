//! Safety layer (ADR 0006): everything that sits between a proposed action and the browser.
//! Page text is fenced as untrusted, origins are allowlisted per task, irreversible actions
//! and captchas need out-of-band confirmation, secrets resolve only at action time, and every
//! decision lands in an append-only audit log.

mod allowlist;
mod audit;
mod captcha;
mod classify;
mod confirm;
mod guarded;
mod untrusted;
mod vault;

pub use allowlist::OriginAllowlist;
pub use audit::{AuditDecision, AuditEntry, AuditLog};
pub use captcha::{CaptchaKind, detect_captcha};
pub use classify::{element_label, irreversible_reason, is_irreversible_text, live_reason};
pub use confirm::{
    ChannelConfirm, NativeDialogConfirm, PendingConfirm, TtyConfirm, clean, message,
};
pub use guarded::{Guard, Guarded, is_local_service, origin, summary};
pub use untrusted::wrap_untrusted;
pub use vault::{Resolved, Vault, VaultGrants, action_placeholders, placeholders};
