//! Safety layer (ADR 0006): everything that sits between a proposed action and the browser.
//! Page text is fenced as untrusted, origins are allowlisted per task, irreversible actions
//! and captchas need out-of-band confirmation, secrets resolve only at action time, and every
//! decision lands in an append-only audit log.

mod allowlist;
mod audit;
mod captcha;
mod classify;
mod confirm;
mod untrusted;
mod vault;

pub use allowlist::OriginAllowlist;
pub use audit::{AuditDecision, AuditEntry, AuditLog};
pub use captcha::{CaptchaKind, detect_captcha};
pub use classify::{irreversible_reason, is_irreversible_text};
pub use confirm::{ChannelConfirm, NativeDialogConfirm, PendingConfirm, TtyConfirm};
pub use untrusted::wrap_untrusted;
pub use vault::{Resolved, Vault};
