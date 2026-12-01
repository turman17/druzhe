//! Daemon <-> extension wire protocol: JSON text frames over a local WebSocket.

use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum RelayMsg {
    /// Extension -> daemon on connect. `token` is absent until the extension is paired.
    Hello {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        token: Option<String>,
        ext_version: String,
    },
    /// Daemon -> extension: pairing code the user confirms in the extension UI.
    Pair {
        code: String,
    },
    /// Daemon -> extension: attach `chrome.debugger` to a tab.
    Attach {
        tab_id: i64,
    },
    Detach,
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
                token: Some("t".into()),
                ext_version: "0.1.0".into(),
            },
            json!({"type": "hello", "token": "t", "ext_version": "0.1.0"}),
        );
        rt(
            RelayMsg::Hello {
                token: None,
                ext_version: "0.1.0".into(),
            },
            json!({"type": "hello", "ext_version": "0.1.0"}),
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
    fn unknown_type_is_error() {
        assert!(serde_json::from_value::<RelayMsg>(json!({"type": "bogus"})).is_err());
    }
}
