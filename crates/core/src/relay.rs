//! Daemon <-> extension wire protocol: JSON text frames over a local WebSocket.
//!
//! Handshake. Unpaired: `Hello` (no nonce) -> `Pair` -> user confirms -> `Paired` (the only
//! time the token crosses the wire). Paired: each side proves it holds the token without
//! sending it: `Hello { nonce: n_e }` -> `Challenge { nonce: n_d, proof: HMAC(token,
//! "daemon", n_e, n_d) }` -> `Auth { proof: HMAC(token, "extension", n_d, n_e) }`. Neither side
//! handles anything else until its peer's proof checks out.

use std::fmt;

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// A secret string: serialized as is, but `Debug` never prints it (logs, panics).
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Secret(pub String);

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(<redacted>)")
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum RelayMsg {
    /// Extension -> daemon on connect. A paired extension sends a fresh random `nonce` and
    /// expects a `Challenge`; an unpaired one sends none and expects `Pair`.
    Hello {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        nonce: Option<String>,
        ext_version: String,
    },
    /// Daemon -> extension: the daemon's nonce and its proof over the extension's nonce.
    Challenge {
        nonce: String,
        proof: String,
    },
    /// Extension -> daemon: the extension's proof over the daemon's nonce.
    Auth {
        proof: String,
    },
    /// Daemon -> extension: pairing code the user confirms in the extension UI.
    Pair {
        code: String,
    },
    /// Daemon -> extension, only after `Pair` on the same socket: pairing confirmed; the
    /// extension stores `token` and later proves it holds it (see the module docs).
    Paired {
        token: Secret,
    },
    /// Daemon -> extension: attach `chrome.debugger` to a tab.
    Attach {
        tab_id: i64,
    },
    Detach,
    /// Extension -> daemon: a tab is now attached, from a daemon `Attach` or the popup.
    Attached {
        tab_id: i64,
    },
    /// Extension -> daemon: the debugger detached (user closed the infobar, tab closed, or a
    /// failed `Attach`). `reason` is Chrome's detach reason or `attach_failed: ...`.
    Detached {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tab_id: Option<i64>,
        reason: String,
    },
    /// Daemon -> extension, right after `Hello`: what is serving it (`daemon`, `ui`, `mcp`)
    /// and, for the dashboard, its URL for the popup's "Open dashboard" link.
    Welcome {
        mode: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        dashboard_url: Option<String>,
    },
    /// Native host -> extension: whether a daemon is reachable on the local socket. The host
    /// keeps the Chrome port open and polls while none is (`daemon: false`).
    HostStatus {
        daemon: bool,
    },
    /// Extension -> daemon: a request (`ListTabs`, `Attach`) failed; answers it instead of
    /// leaving the daemon to time out.
    Error {
        message: String,
    },
    /// Daemon -> extension keepalive; MV3 service workers sleep after ~30 s idle.
    Ping,
    Pong,
    /// Daemon -> extension: ask for the tab list.
    ListTabs,
    /// Extension -> daemon: reply to `ListTabs`.
    Tabs {
        tabs: Vec<TabInfo>,
    },
    /// Daemon -> extension: a CDP command to forward.
    Cdp {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session_id: Option<String>,
        id: u64,
        method: String,
        #[serde(default)]
        params: Value,
    },
    /// Extension -> daemon: reply to `Cdp` with the same `id`.
    CdpResult {
        id: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        result: Option<Value>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<CdpError>,
    },
    /// Extension -> daemon: a CDP event.
    CdpEvent {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session_id: Option<String>,
        method: String,
        #[serde(default)]
        params: Value,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TabInfo {
    pub id: i64,
    pub url: String,
    pub title: String,
    #[serde(default)]
    pub active: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CdpError {
    pub code: i64,
    pub message: String,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn rt(msg: RelayMsg, wire: Value) {
        assert_eq!(serde_json::to_value(&msg).unwrap(), wire);
        assert_eq!(serde_json::from_value::<RelayMsg>(wire).unwrap(), msg);
    }

    #[test]
    fn messages_round_trip() {
        rt(
            RelayMsg::Hello {
                nonce: Some("n1".into()),
                ext_version: "0.1.0".into(),
            },
            json!({"type": "hello", "nonce": "n1", "ext_version": "0.1.0"}),
        );
        rt(
            RelayMsg::Hello {
                nonce: None,
                ext_version: "0.1.0".into(),
            },
            json!({"type": "hello", "ext_version": "0.1.0"}),
        );
        rt(
            RelayMsg::Challenge {
                nonce: "n2".into(),
                proof: "p1".into(),
            },
            json!({"type": "challenge", "nonce": "n2", "proof": "p1"}),
        );
        rt(
            RelayMsg::Auth { proof: "p2".into() },
            json!({"type": "auth", "proof": "p2"}),
        );
        rt(
            RelayMsg::Pair {
                code: "4821".into(),
            },
            json!({"type": "pair", "code": "4821"}),
        );
        rt(
            RelayMsg::Attach { tab_id: 7 },
            json!({"type": "attach", "tab_id": 7}),
        );
        rt(RelayMsg::Detach, json!({"type": "detach"}));
        rt(
            RelayMsg::Paired {
                token: Secret("t".into()),
            },
            json!({"type": "paired", "token": "t"}),
        );
        rt(
            RelayMsg::Attached { tab_id: 7 },
            json!({"type": "attached", "tab_id": 7}),
        );
        rt(
            RelayMsg::Detached {
                tab_id: Some(7),
                reason: "canceled_by_user".into(),
            },
            json!({"type": "detached", "tab_id": 7, "reason": "canceled_by_user"}),
        );
        rt(
            RelayMsg::Welcome {
                mode: "ui".into(),
                dashboard_url: Some("http://127.0.0.1:3100/#token=t".into()),
            },
            json!({"type": "welcome", "mode": "ui",
                   "dashboard_url": "http://127.0.0.1:3100/#token=t"}),
        );
        rt(
            RelayMsg::Welcome {
                mode: "daemon".into(),
                dashboard_url: None,
            },
            json!({"type": "welcome", "mode": "daemon"}),
        );
        rt(
            RelayMsg::HostStatus { daemon: false },
            json!({"type": "host_status", "daemon": false}),
        );
        rt(
            RelayMsg::Error {
                message: "tabs: boom".into(),
            },
            json!({"type": "error", "message": "tabs: boom"}),
        );
        rt(RelayMsg::Ping, json!({"type": "ping"}));
        rt(RelayMsg::Pong, json!({"type": "pong"}));
        rt(RelayMsg::ListTabs, json!({"type": "list_tabs"}));
        rt(
            RelayMsg::Tabs {
                tabs: vec![TabInfo {
                    id: 7,
                    url: "https://x.test/".into(),
                    title: "X".into(),
                    active: true,
                }],
            },
            json!({"type": "tabs", "tabs": [
                {"id": 7, "url": "https://x.test/", "title": "X", "active": true}
            ]}),
        );
        rt(
            RelayMsg::Cdp {
                session_id: None,
                id: 1,
                method: "Runtime.evaluate".into(),
                params: json!({"expression": "1+1"}),
            },
            json!({"type": "cdp", "id": 1, "method": "Runtime.evaluate",
                   "params": {"expression": "1+1"}}),
        );
        rt(
            RelayMsg::CdpResult {
                id: 1,
                result: Some(json!({"result": {"value": 2}})),
                error: None,
            },
            json!({"type": "cdp_result", "id": 1, "result": {"result": {"value": 2}}}),
        );
        rt(
            RelayMsg::CdpResult {
                id: 2,
                result: None,
                error: Some(CdpError {
                    code: -32000,
                    message: "nope".into(),
                }),
            },
            json!({"type": "cdp_result", "id": 2,
                   "error": {"code": -32000, "message": "nope"}}),
        );
        rt(
            RelayMsg::CdpEvent {
                session_id: Some("S".into()),
                method: "Page.loadEventFired".into(),
                params: json!({"timestamp": 1.5}),
            },
            json!({"type": "cdp_event", "session_id": "S",
                   "method": "Page.loadEventFired", "params": {"timestamp": 1.5}}),
        );
    }

    #[test]
    fn cdp_params_default_to_null() {
        let m: RelayMsg =
            serde_json::from_value(json!({"type": "cdp", "id": 3, "method": "Page.enable"}))
                .unwrap();
        assert!(matches!(
            m,
            RelayMsg::Cdp {
                params: Value::Null,
                ..
            }
        ));
    }

    #[test]
    fn debug_never_prints_the_token() {
        let m = RelayMsg::Paired {
            token: Secret("s3cr3t".into()),
        };
        assert!(!format!("{m:?}").contains("s3cr3t"));
    }

    #[test]
    fn unknown_type_is_error() {
        assert!(serde_json::from_value::<RelayMsg>(json!({"type": "bogus"})).is_err());
    }
}
