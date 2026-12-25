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
    /// Starts with `stale_ref:` or `ambiguous:` when it is one of those, else shows as
    /// `not_found:`.
    #[error("{}", coded(.0, Code::NotFound.as_str()))]
    NotFound(String),
    /// Starts with `denied_by_user:`, `approval_timeout:` or `may_have_run:` when it is one of
    /// those, else shows as `denied:` (a rule's refusal).
    #[error("{}", coded(.0, "denied"))]
    Denied(String),
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
    /// The page was checked and the action refused before anything was sent to it (a
    /// covered element, `covered:`): nothing ran, so it is safe to fix the page and try again.
    #[error("{0}")]
    Refused(String),
    /// The extension refused a request itself (`RelayMsg::Error`), e.g. a tab it does not
    /// allow or a page Chrome keeps from extensions. Only the relay makes these; page text
    /// never does.
    #[error("extension: {0}")]
    Extension(String),
    #[error("{0}")]
    Other(String),
}

pub type Result<T, E = Error> = std::result::Result<T, E>;

/// The stable codes an error's message starts with (`stale_ref: ref e4 is stale ...`), so
/// hosts branch on the code instead of parsing prose.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Code {
    /// Another element covers the target; nothing ran.
    Covered,
    /// The target is outside the viewport.
    Offscreen,
    /// The ref is from a page or frame that is gone: take a new snapshot.
    StaleRef,
    NotFound,
    /// Several elements match.
    Ambiguous,
    Timeout,
    /// The user said no; nothing ran (or a held click ran and sent nothing).
    DeniedByUser,
    /// Nobody answered the approval in time; not a "no", and nothing ran.
    ApprovalTimeout,
    /// An approved action errored after it was sent: check the page, never retry it.
    MayHaveRun,
    /// The user pressed Stop for this task: stop and tell them what was done.
    Stopped,
    /// The user is driving the tab (Take over): wait until they hand it back.
    Paused,
}

impl Code {
    pub const ALL: [Code; 11] = [
        Code::Covered,
        Code::Offscreen,
        Code::StaleRef,
        Code::NotFound,
        Code::Ambiguous,
        Code::Timeout,
        Code::DeniedByUser,
        Code::ApprovalTimeout,
        Code::MayHaveRun,
        Code::Stopped,
        Code::Paused,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Code::Covered => "covered",
            Code::Offscreen => "offscreen",
            Code::StaleRef => "stale_ref",
            Code::NotFound => "not_found",
            Code::Ambiguous => "ambiguous",
            Code::Timeout => "timeout",
            Code::DeniedByUser => "denied_by_user",
            Code::ApprovalTimeout => "approval_timeout",
            Code::MayHaveRun => "may_have_run",
            Code::Stopped => "stopped",
            Code::Paused => "paused",
        }
    }

    /// The code `m` starts with, as `code: ...`.
    pub fn of(m: &str) -> Option<Code> {
        Code::ALL.into_iter().find(|c| {
            m.strip_prefix(c.as_str())
                .is_some_and(|rest| rest.starts_with(':'))
        })
    }
}

impl std::fmt::Display for Code {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// `m` as is when it starts with a code, else headed `head: `.
fn coded(m: &str, head: &str) -> String {
    match Code::of(m) {
        Some(_) => m.to_string(),
        None => format!("{head}: {m}"),
    }
}

/// Starts the `Denied` message the guard returns when an action the user approved then
/// errored: it may have run (a submit whose navigation timed out), so callers stop and never
/// retry or heal it.
pub const MAY_HAVE_RUN: &str = "may_have_run: the approved action may have run";

/// Starts the `Refused` error of an upload whose files the input did not take (in the
/// extension, Chrome refuses them while "Allow access to file URLs" is off).
pub const FILES_NOT_ATTACHED: &str = "the file input did not take the files";

impl Error {
    /// An approved action errored after it was sent: stop, do not run it again.
    pub fn may_have_run(&self) -> bool {
        matches!(self, Error::Denied(m) if m.starts_with(MAY_HAVE_RUN))
    }

    /// The stable code this error's message starts with, if it has one.
    pub fn code(&self) -> Option<Code> {
        match self {
            Error::Timeout(_) => Some(Code::Timeout),
            Error::NotFound(m) => Code::of(m).or(Some(Code::NotFound)),
            Error::Denied(m) | Error::Refused(m) => Code::of(m),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_start_with_their_code() {
        let cases = [
            (
                Error::Timeout("page did not load".into()),
                Some(Code::Timeout),
            ),
            (
                Error::NotFound("no element matches x".into()),
                Some(Code::NotFound),
            ),
            (
                Error::NotFound("stale_ref: ref e4 is stale".into()),
                Some(Code::StaleRef),
            ),
            (
                Error::Denied("denied_by_user: user denied x".into()),
                Some(Code::DeniedByUser),
            ),
            (
                Error::Denied(format!("{MAY_HAVE_RUN} (timed out)")),
                Some(Code::MayHaveRun),
            ),
            (
                Error::Refused("covered: click refused".into()),
                Some(Code::Covered),
            ),
            (Error::Denied("not on the allowlist".into()), None),
            (Error::Refused("upload needs a file".into()), None),
        ];
        for (e, code) in cases {
            assert_eq!(e.code(), code, "{e}");
            if let Some(c) = code {
                assert!(e.to_string().starts_with(&format!("{c}: ")), "{e}");
            }
        }
        assert_eq!(
            Error::Denied("not on the allowlist".into()).to_string(),
            "denied: not on the allowlist"
        );
        // A code only counts as the whole first word.
        assert_eq!(Code::of("timeouts: x"), None);
        assert!(Error::Denied(format!("{MAY_HAVE_RUN} (x)")).may_have_run());
    }
}
