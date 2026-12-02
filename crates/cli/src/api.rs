//! JSON-lines API over the daemon socket, shaped like agent-browser's:
//! `{"id", "action", ...}` in, `{"id", "success", "data", "error"}` out, one object per line.

use std::collections::BTreeMap;
use std::path::PathBuf;

use bagent_core::{Action, SnapshotOpts, Target};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Request {
    #[serde(default)]
    pub id: String,
    #[serde(flatten)]
    pub cmd: Command,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum Command {
    Status,
    Shutdown,
    /// Connects to Chrome (if not yet) and attaches to a tab. With no source, follows
    /// `chrome.mode` from the config.
    Attach {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ws_url: Option<String>,
        /// `--remote-debugging-port` of a Chrome on 127.0.0.1.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        port: Option<u16>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        user_data_dir: Option<PathBuf>,
        #[serde(default)]
        extension: bool,
        /// Tab id, or its index in `tabs`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tab: Option<String>,
    },
    Tabs,
    /// Opens `url` in a new agent-owned tab and makes it current.
    TabOpen {
        url: String,
    },
    /// Makes a tab current (attaching it if allowed) and brings it to the front.
    TabSwitch {
        tab_id: String,
    },
    /// Closes a tab the agent opened.
    TabClose {
        tab_id: String,
    },
    Snapshot {
        #[serde(default)]
        opts: SnapshotOpts,
    },
    Act {
        step: Action,
        /// Origin allowlist for this action; empty uses the config default.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        allow: Vec<String>,
        /// `generation` of the snapshot the step's ref came from; a ref from an older snapshot (any
        /// client's snapshot or a navigation renumbers refs) is refused.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        generation: Option<u64>,
    },
    Read {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        target: Option<Target>,
    },
    FlowList,
    FlowShow {
        name: String,
    },
    FlowExport {
        name: String,
    },
    FlowImport {
        json: String,
    },
    FlowDelete {
        name: String,
    },
    FlowRun {
        name: String,
        #[serde(default)]
        vars: BTreeMap<String, String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        allow: Vec<String>,
    },
    /// Learned approvals: what buttons were seen to do, and the user's choices.
    LearnedList,
    /// Forgets one remembered button by its key (from `LearnedList`).
    LearnedForget {
        key: String,
    },
    /// Runs a task with the standalone agent. Streams `{"id", "event"}` lines before the
    /// final response.
    Run(RunArgs),
    /// Native messaging host only: after the ok response, the connection carries `RelayMsg`
    /// JSON lines between the daemon and the extension until either side closes.
    ExtensionLink,
    /// `bagent ui` while another process (`bagent mcp`) holds the socket: that process serves
    /// the dashboard on `port` (0: any free one) and returns its `url`.
    UiStart {
        #[serde(default)]
        port: u16,
    },
}

/// `bagent run`: the task and its overrides.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct RunArgs {
    pub task: String,
    /// Flow name to replay or save under; default: derived from the task text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub flow: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub vars: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allow: Vec<String>,
    /// `provider/model`, overriding `[tiers]`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tier_top: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tier_cheap: Option<String>,
    #[serde(default)]
    pub no_overlay: bool,
    /// Record the run as a GIF under `data_dir/recordings`.
    #[serde(default)]
    pub record: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Response {
    #[serde(default)]
    pub id: String,
    pub success: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl Response {
    pub fn ok(id: impl Into<String>, data: Value) -> Self {
        Self {
            id: id.into(),
            success: true,
            data: Some(data),
            error: None,
        }
    }

    pub fn err(id: impl Into<String>, error: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            success: false,
            data: None,
            error: Some(error.into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bagent_core::Ref;
    use serde_json::json;

    #[test]
    fn request_wire_format() {
        let r: Request = serde_json::from_value(json!({
            "id": "1", "action": "act",
            "step": {"action": "click", "target": {"ref": "e3"}}
        }))
        .unwrap();
        assert_eq!(
            r.cmd,
            Command::Act {
                step: Action::Click {
                    target: Ref(3).into()
                },
                allow: vec![],
                generation: None,
            }
        );
        let back = serde_json::to_value(&r).unwrap();
        assert_eq!(back["action"], "act");
        assert_eq!(back["step"]["action"], "click");
    }

    #[test]
    fn defaults_fill_optional_fields() {
        let r: Request = serde_json::from_value(json!({"action": "snapshot"})).unwrap();
        assert_eq!(r.id, "");
        assert_eq!(
            r.cmd,
            Command::Snapshot {
                opts: SnapshotOpts::default()
            }
        );
        let r: Request =
            serde_json::from_value(json!({"action": "flow_run", "name": "x"})).unwrap();
        assert!(matches!(r.cmd, Command::FlowRun { vars, .. } if vars.is_empty()));
    }

    #[test]
    fn response_wire_format() {
        assert_eq!(
            serde_json::to_value(Response::ok("7", json!({"a": 1}))).unwrap(),
            json!({"id": "7", "success": true, "data": {"a": 1}})
        );
        assert_eq!(
            serde_json::to_value(Response::err("7", "boom")).unwrap(),
            json!({"id": "7", "success": false, "error": "boom"})
        );
    }

    #[test]
    fn run_wire_format() {
        let r: Request =
            serde_json::from_value(json!({"action": "run", "task": "do it", "flow": "f"})).unwrap();
        let Command::Run(a) = &r.cmd else { panic!() };
        assert_eq!((a.task.as_str(), a.flow.as_deref()), ("do it", Some("f")));
        assert!(!a.no_overlay);
        assert!(!a.record);
        assert_eq!(serde_json::to_value(&r).unwrap()["action"], "run");
        let rec: Request =
            serde_json::from_value(json!({"action": "run", "task": "t", "record": true})).unwrap();
        assert!(matches!(rec.cmd, Command::Run(a) if a.record));
    }

    #[test]
    fn tab_wire_format() {
        let r: Request =
            serde_json::from_value(json!({"action": "tab_switch", "tab_id": "7"})).unwrap();
        assert_eq!(r.cmd, Command::TabSwitch { tab_id: "7".into() });
        let r: Request =
            serde_json::from_value(json!({"action": "tab_open", "url": "https://a.test/"}))
                .unwrap();
        assert!(matches!(r.cmd, Command::TabOpen { .. }));
        let r: Request =
            serde_json::from_value(json!({"action": "tab_close", "tab_id": "7"})).unwrap();
        assert!(matches!(r.cmd, Command::TabClose { .. }));
    }

    #[test]
    fn ui_start_wire_format() {
        let r: Request =
            serde_json::from_value(json!({"action": "ui_start", "port": 3100})).unwrap();
        assert_eq!(r.cmd, Command::UiStart { port: 3100 });
    }

    #[test]
    fn unknown_action_is_error() {
        assert!(serde_json::from_value::<Request>(json!({"action": "nope"})).is_err());
    }
}
