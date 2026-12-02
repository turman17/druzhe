/// Errors shared across crates. Crate-specific failures map into these variants.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("parse: {0}")]
    Parse(String),
    #[error("invalid locator: {0}")]
    Locator(String),
    #[error("cdp {code}: {message}")]
    Cdp { code: i64, message: String },
    #[error("transport: {0}")]
    Transport(String),
    #[error("timeout: {0}")]
    Timeout(String),
    #[error("not found: {0}")]
    NotFound(String),
    #[error("denied: {0}")]
    Denied(String),
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
    /// The page was checked and the action refused before anything was sent to it (a
    /// covered element): nothing ran, so it is safe to fix the page and try again.
    #[error("{0}")]
    Refused(String),
    #[error("{0}")]
    Other(String),
}

pub type Result<T, E = Error> = std::result::Result<T, E>;

/// Starts the `Denied` message the guard returns when an action the user approved then
/// errored: it may have run (a submit whose navigation timed out), so callers stop and never
/// retry or heal it.
pub const MAY_HAVE_RUN: &str = "the approved action may have run";

impl Error {
    /// An approved action errored after it was sent: stop, do not run it again.
    pub fn may_have_run(&self) -> bool {
        matches!(self, Error::Denied(m) if m.starts_with(MAY_HAVE_RUN))
    }
}
