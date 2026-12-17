//! Traits use `async-trait` because the daemon picks a transport (direct CDP, extension
//! relay, test fake) at runtime and holds it as `Arc<dyn Browser>`; native async fn in
//! traits is not object-safe.

use async_trait::async_trait;
use serde::{Deserialize, Serialize};

use crate::{Action, Postcondition, Result, Snapshot, Target};

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnapshotOpts {
    /// Only interactive elements (`-i`).
    #[serde(default)]
    pub interactive: bool,
    #[serde(default)]
    pub compact: bool,
    /// CSS selector to scope the snapshot to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub depth: Option<u32>,
    /// Form fields only (`form`): each field's label, kind, state, options and ref, radios and
    /// checkboxes grouped. Takes `scope`; ignores the other options.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub form: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActOutcome {
    /// URL after the action settled.
    pub url: String,
    /// True when the action caused a top-level navigation, which invalidates refs.
    pub navigated: bool,
    /// What the action was seen to do, for learned approvals.
    #[serde(default)]
    pub effects: Effects,
    /// Set when the action continued before the page fully settled, e.g. a `wait idle` on a
    /// page whose network never goes quiet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// What an action did, observed by the browser while it ran (never taken from page text).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Effects {
    /// Requests that change data on the site, e.g. `POST /stories` (method and path only).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mutations: Vec<String>,
    /// The top-level page navigated.
    #[serde(default)]
    pub navigated: bool,
}

/// The live element an action would act on, read from the page at act time. The guard judges
/// this, never names a caller wrote.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Element {
    /// Accessibility role, e.g. `button`, `textbox`; empty when the node has none.
    pub role: String,
    /// Accessible name, else the visible text; empty when it has neither.
    pub name: String,
    /// Visible text (or an input's value), trimmed and capped.
    #[serde(default)]
    pub text: String,
    /// Lowercase tag name, e.g. `button`, `input`, `body`.
    pub tag: String,
    /// Activating it submits a form (a submit button or input).
    pub submits: bool,
    /// It belongs to a `<form>`.
    pub in_form: bool,
    /// A search field: `type=search`, or inside a `role=search` landmark.
    pub search: bool,
    /// A submit, or a field (Enter submits), whose form opens its result in another tab or
    /// window (`target`).
    #[serde(default)]
    pub new_tab: bool,
    /// Origin of the document the element is in (an iframe's own), when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<String>,
    /// For a submit button or a text field: labels of fields in its form that fail
    /// validation (an empty required field, a bad pattern). Values are never read.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub missing: Vec<String>,
}

#[async_trait]
pub trait Browser: Send + Sync {
    async fn snapshot(&self, opts: &SnapshotOpts) -> Result<Snapshot>;
    async fn act(&self, action: &Action) -> Result<ActOutcome>;
    /// `act`, and whether the user confirmed the action before it ran (the guard asked).
    /// An unguarded browser never asks.
    async fn act_confirmed(&self, action: &Action) -> Result<(ActOutcome, bool)> {
        Ok((self.act(action).await?, false))
    }
    /// `act` for a click whose effects are unknown: it runs at once, and the first request it
    /// sends that may change data (not GET, HEAD, OPTIONS or a ping) waits for `hold`. On a
    /// deny nothing is sent and the act fails with `Error::Denied`. `Ok(None)` when this
    /// browser can't hold requests (nothing ran): the caller asks before acting instead.
    async fn act_holding(&self, _action: &Action, _hold: &dyn Hold) -> Result<Option<ActOutcome>> {
        Ok(None)
    }
    /// The element `target` resolves to right now, or the focused element when `None`.
    /// `Ok(None)` means it cannot be told (callers fail closed); an error means the target
    /// does not resolve, so acting on it would fail too.
    async fn describe(&self, _target: Option<&Target>) -> Result<Option<Element>> {
        Ok(None)
    }
    /// Visible text of the page, or of `scope` when given.
    async fn read_text(&self, scope: Option<&Target>) -> Result<String>;
    async fn url(&self) -> Result<String>;
    async fn check(&self, cond: &Postcondition) -> Result<bool>;
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfirmRequest {
    /// Human-readable action summary, e.g. `click "Submit application"`.
    pub summary: String,
    pub origin: String,
    pub reason: String,
    /// The action as planned, vault placeholders (`{{profile.email}}`) left unresolved so a
    /// confirmation UI can show them without the secrets.
    pub action: Action,
    /// The run this belongs to, when the caller tracks runs (daemon replays do).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
    /// The audit task id, e.g. `flow:apply` or `act:123-4`.
    #[serde(default)]
    pub task_id: String,
    /// What Druzhe learned about this element before, for the prompt: e.g.
    /// `last time it sent POST /stories`, or that this is the first time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub learned: Option<String>,
    /// What a held click is about to send, readable for the prompt; `None` when asked before
    /// acting (nothing is known to be sent yet).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sending: Option<Sending>,
    /// `sending` with the profile values the user may see shown as themselves, for the
    /// channels only the user sees. Never serialized, so the host, the audit log and any
    /// other serialized copy keep the placeholders.
    #[serde(skip)]
    pub revealed: Option<Revealed>,
}

impl ConfirmRequest {
    /// What a prompt only the user sees shows: the revealed preview, else the masked one.
    pub fn shown(&self) -> Option<&Sending> {
        self.revealed
            .as_ref()
            .map(|r| &r.0)
            .or(self.sending.as_ref())
    }
}

/// A [`Sending`] holding the user's own profile values. No `Serialize`; `Debug` is redacted.
#[derive(Clone, PartialEq, Eq)]
pub struct Revealed(pub Sending);

impl std::fmt::Debug for Revealed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Revealed(<redacted>)")
    }
}

/// A held request, shown to the user before it is sent. Built from page data: untrusted.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sending {
    /// e.g. `POST`.
    pub method: String,
    /// Scheme, host and path; no query string.
    pub url: String,
    /// Readable fields of the body, in order: profile values masked as `{{profile.key}}`,
    /// secrets (password/token-like names) as `(hidden)`, long values shortened, files by name.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fields: Vec<Field>,
    /// More fields or body than shown.
    #[serde(default)]
    pub truncated: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Field {
    pub name: String,
    pub value: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Decision {
    Approve,
    Deny,
}

/// What [`Browser::act_holding`] reports to while it acts.
#[async_trait]
pub trait Hold: Send + Sync {
    /// Called once requests are held, just before the action runs; an error stops it unrun.
    fn starting(&self) -> Result<()> {
        Ok(())
    }
    /// The action is about to send `sending`; the request waits for the answer.
    async fn approve(&self, sending: &Sending) -> Result<Decision>;
}

/// Out-of-band confirmation (elicitation, dialog, tty). Implementations must never let a
/// model answer.
#[async_trait]
pub trait Confirm: Send + Sync {
    async fn confirm(&self, req: &ConfirmRequest) -> Result<Decision>;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Ref;
    use std::sync::Arc;

    struct Fake;

    #[async_trait]
    impl Browser for Fake {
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
            Ok("about:blank".into())
        }
        async fn check(&self, _: &Postcondition) -> Result<bool> {
            Ok(true)
        }
    }

    struct Deny;

    #[async_trait]
    impl Confirm for Deny {
        async fn confirm(&self, _: &ConfirmRequest) -> Result<Decision> {
            Ok(Decision::Deny)
        }
    }

    fn block_on<F: std::future::Future>(f: F) -> F::Output {
        let waker = std::task::Waker::noop();
        let mut cx = std::task::Context::from_waker(waker);
        let mut f = std::pin::pin!(f);
        loop {
            if let std::task::Poll::Ready(v) = f.as_mut().poll(&mut cx) {
                return v;
            }
        }
    }

    #[test]
    fn traits_are_object_safe() {
        let b: Arc<dyn Browser> = Arc::new(Fake);
        let c: Arc<dyn Confirm> = Arc::new(Deny);
        let a = Action::Click {
            target: Ref(1).into(),
        };
        assert_eq!(block_on(b.url()).unwrap(), "about:blank");
        assert!(!block_on(b.act(&a)).unwrap().navigated);
        let req = ConfirmRequest {
            learned: None,
            summary: "click".into(),
            origin: "https://x.test".into(),
            reason: "submit".into(),
            action: a.clone(),
            run_id: None,
            task_id: "t".into(),
            sending: None,
            revealed: None,
        };
        assert_eq!(block_on(c.confirm(&req)).unwrap(), Decision::Deny);
    }
}
