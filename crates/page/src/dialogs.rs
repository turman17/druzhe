//! Answers the page's JavaScript dialogs (`alert`, `confirm`, `prompt`, "Leave site?"). An open
//! dialog freezes the tab: every command waits until someone answers it. Nothing is agreed to:
//! an alert is closed, a confirm or prompt is cancelled, and the first "Leave site?" keeps the
//! page (it may hold unsaved work) until the agent navigates again. What the dialog said is
//! page text and is never repeated.

use std::sync::{Mutex, PoisonError};

use bagent_cdp::CdpTransport;
use serde_json::{Value, json};
use tokio::sync::Notify;

#[derive(Default)]
pub(crate) struct Dialogs {
    state: Mutex<State>,
    /// Woken when a "Leave site?" kept the page, so a navigation stops waiting for it.
    pub stayed: Notify,
}

#[derive(Default)]
struct State {
    /// What was answered since the last `take_notes`.
    notes: Vec<String>,
    /// The next "Leave site?" is accepted: the agent navigated again after being told.
    leave: bool,
}

/// What the agent is told after a page kept it from leaving.
pub(crate) const STAYED: &str = "the page asked before leaving (it may have unsaved changes), \
     so Druzhe stayed; save first, or navigate again to leave anyway";

impl Dialogs {
    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Answers the dialog a `Page.javascriptDialogOpening` event (`params`) reports.
    pub async fn answer(&self, cdp: &dyn CdpTransport, session: Option<&str>, params: &Value) {
        let (accept, note) = match params["type"].as_str().unwrap_or_default() {
            "alert" => (true, "the page showed an alert; Druzhe closed it"),
            "beforeunload" => {
                let mut s = self.state();
                let leave = std::mem::take(&mut s.leave);
                if leave {
                    (true, "left the page despite its warning about leaving")
                } else {
                    s.leave = true;
                    (false, STAYED)
                }
            }
            "prompt" => (
                false,
                "the page asked for input in a prompt; Druzhe cancelled it",
            ),
            _ => (
                false,
                "the page asked to confirm something; Druzhe answered Cancel",
            ),
        };
        let _ = cdp
            .send(
                session,
                "Page.handleJavaScriptDialog",
                json!({ "accept": accept }),
            )
            .await;
        self.state().notes.push(note.into());
        if note == STAYED {
            self.stayed.notify_waiters();
        }
    }

    /// Answers given since the last call, oldest first.
    pub fn take_notes(&self) -> Vec<String> {
        std::mem::take(&mut self.state().notes)
    }

    /// Any action but a navigation ends the agent's chance to leave anyway.
    pub fn keep_page(&self) {
        self.state().leave = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::act::fake::Fake;

    async fn answered(d: &Dialogs, kind: &str) -> bool {
        let f = Fake::new(|_, _, _| Ok(json!({})));
        d.answer(
            &f,
            Some("T"),
            &json!({ "type": kind, "message": "page text" }),
        )
        .await;
        let calls = f.calls("Page.handleJavaScriptDialog");
        assert_eq!(calls[0].0.as_deref(), Some("T"));
        calls[0].1["accept"].as_bool().unwrap()
    }

    #[tokio::test]
    async fn nothing_is_agreed_to() {
        let d = Dialogs::default();
        assert!(answered(&d, "alert").await);
        assert!(!answered(&d, "confirm").await);
        assert!(!answered(&d, "prompt").await);
        let notes = d.take_notes();
        assert_eq!(notes.len(), 3);
        assert!(notes.iter().all(|n| !n.contains("page text")), "{notes:?}");
        assert!(d.take_notes().is_empty());
    }

    #[tokio::test]
    async fn leaving_takes_a_second_navigation() {
        let d = Dialogs::default();
        assert!(!answered(&d, "beforeunload").await);
        assert_eq!(d.take_notes(), [STAYED]);
        assert!(answered(&d, "beforeunload").await);
        // Once left (or after any other action), the next warning keeps the page again.
        assert!(!answered(&d, "beforeunload").await);
        d.keep_page();
        assert!(!answered(&d, "beforeunload").await);
    }
}
